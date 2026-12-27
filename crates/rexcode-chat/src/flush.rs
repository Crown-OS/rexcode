//! Delivering queued messages to the daemon, one turn at a time.

use std::collections::HashSet;

use anyhow::{Context, Result, bail};
use rexcode_cli::{Client, request};
use rexcode_protocol::{
    CommandId, ConversationId, ConversationState, Outcome, Request, Response, Sequence,
};
use rusqlite::{OptionalExtension, params};

use crate::delegation::complete_if_idle;
use crate::queue::{delete, requeue};
use crate::{ChatStore, Phase, QueueItem};

/// Rejections made before anything ran, so sending again is safe.
const BUSY: [&str; 2] = ["turn in progress", "too many active turns"];

/// The daemon connection. An error means delivery is unknown.
pub trait Transport {
    fn send(&self, request: &Request) -> Result<Response>;

    /// The daemon's current state of a conversation.
    fn state(&self, conversation: ConversationId) -> Result<ConversationState> {
        match self.send(&request::replay(conversation, Sequence::START))? {
            Response::Replay(replay) => {
                let mut state = ConversationState::new(conversation);
                state.resume(&replay)?;
                Ok(state)
            }
            Response::Error(message) => bail!("daemon rejected replay: {message}"),
            Response::Submitted(_) => bail!("unexpected daemon response"),
        }
    }
}

impl Transport for Client {
    fn send(&self, request: &Request) -> Result<Response> {
        Client::send(self, request)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlushReport {
    /// Messages whose turns ended and left the queue.
    pub finished: usize,
    /// A turn is still running or the daemon is busy; flush again later.
    pub waiting: bool,
    pub blocked: Option<String>,
}

impl ChatStore {
    /// Reconciles and sends the chat's queue in order until it is empty or
    /// cannot advance. A transport error leaves the queue safe to flush again.
    pub fn flush(
        &mut self,
        chat: ConversationId,
        transport: &dyn Transport,
    ) -> Result<FlushReport> {
        let title = self.chat(chat)?.title;
        let mut report = FlushReport::default();
        let mut submitted = HashSet::new();
        while let Some(head) = self.queue(chat)?.into_iter().next() {
            if let Phase::Blocked(reason) = &head.phase {
                report.blocked = Some(reason.clone());
                break;
            }
            let id = head.command_id;
            let cancelled = self.interrupt_id(id)?;
            let state = transport.state(chat)?;
            self.sync(&state)?;
            let Some(record) = state.command(id) else {
                if cancelled.is_some() {
                    self.settle(&head, &state, false)?;
                } else if submitted.insert(id) {
                    self.submit(&head, &title, &state, transport, &mut report)?;
                } else {
                    report.waiting = true;
                }
                if report.waiting || report.blocked.is_some() {
                    break;
                }
                continue;
            };
            match (&record.outcome, cancelled) {
                (None, interrupt) => {
                    if let Some(interrupt) = interrupt {
                        transport.send(&interrupt_request(interrupt, chat, id))?;
                    }
                    report.waiting = true;
                }
                (Some(_), Some(_)) => {
                    self.settle(&head, &state, false)?;
                    report.finished += 1;
                }
                (Some(Outcome::Succeeded), None) => {
                    self.settle(&head, &state, true)?;
                    report.finished += 1;
                }
                (Some(Outcome::Cancelled), None) => {
                    self.settle(&head, &state, false)?;
                    report.finished += 1;
                }
                (Some(Outcome::Failed(failure)), None) => {
                    if BUSY.contains(&failure.message.as_str()) {
                        let transaction = self.write()?;
                        requeue(&transaction, id)?;
                        transaction.commit()?;
                        report.waiting = true;
                    } else {
                        report.blocked = Some(self.block(id, &failure.message)?);
                    }
                }
                (Some(Outcome::Unresolved { reason }), None) => {
                    report.blocked = Some(self.block(id, reason)?);
                }
            }
            if report.waiting || report.blocked.is_some() {
                break;
            }
        }
        Ok(report)
    }

    fn submit(
        &mut self,
        head: &QueueItem,
        title: &str,
        state: &ConversationState,
        transport: &dyn Transport,
        report: &mut FlushReport,
    ) -> Result<()> {
        if state.title().is_none() {
            // The same command ID every time, so creation is recorded once.
            let command: CommandId = head.chat.to_string().parse()?;
            let create = request::create_conversation(command, title.to_owned())?;
            if let Response::Error(message) = transport.send(&create)? {
                report.blocked = Some(self.block(head.command_id, &message)?);
                return Ok(());
            }
            if transport.state(head.chat)?.title().is_none() {
                let reason = "the daemon did not create the conversation";
                report.blocked = Some(self.block(head.command_id, reason)?);
                return Ok(());
            }
        }
        // Persist the hand-over first. An edit made meanwhile wins the race.
        let claimed = self.connection.execute(
            "UPDATE queue SET phase = 'sent' WHERE command_id = ?1 AND revision = ?2",
            params![head.command_id.to_string(), i64::try_from(head.revision)?],
        )?;
        if claimed == 0 {
            return Ok(());
        }
        let message = if state.messages().is_empty() && self.chat(head.chat)?.forked_from.is_some()
        {
            use std::fmt::Write;
            let mut history = String::new();
            for row in self.history(head.chat)? {
                let role = if row.assistant { "Assistant" } else { "User" };
                writeln!(history, "{role}: {}", row.text)?;
            }
            Request::Submit(rexcode_protocol::CommandEnvelope {
                version: rexcode_protocol::PROTOCOL_VERSION,
                id: head.command_id,
                conversation: head.chat,
                command: rexcode_protocol::Command::ContinueFork {
                    message_id: head.command_id.to_string().parse()?,
                    text: head.text.clone(),
                    history,
                },
            })
        } else {
            request::send_message(head.command_id, head.chat, head.text.clone())?
        };
        match transport.send(&message)? {
            Response::Error(message) => {
                report.blocked = Some(self.block(head.command_id, &message)?);
            }
            Response::Submitted(_) => {}
            Response::Replay(_) => bail!("unexpected daemon response"),
        }
        Ok(())
    }

    /// Removes a finished message and, for a delegated chat whose turn
    /// succeeded, hands its reply to the parent in the same transaction.
    fn settle(
        &mut self,
        head: &QueueItem,
        state: &ConversationState,
        succeeded: bool,
    ) -> Result<()> {
        let transaction = self.write()?;
        delete(&transaction, head.command_id)?;
        if succeeded {
            let reply = state
                .messages()
                .iter()
                .find(|message| message.reply_to == Some(head.command_id))
                .map_or("(no reply)", |message| message.text.as_str());
            complete_if_idle(&transaction, head.chat, reply)?;
        }
        transaction.commit()?;
        Ok(())
    }

    fn block(&mut self, id: CommandId, reason: &str) -> Result<String> {
        self.connection.execute(
            "UPDATE queue SET phase = 'blocked', reason = ?2 WHERE command_id = ?1",
            params![id.to_string(), reason],
        )?;
        Ok(reason.to_owned())
    }

    fn interrupt_id(&self, id: CommandId) -> Result<Option<CommandId>> {
        let stored: Option<Option<String>> = self
            .connection
            .query_row(
                "SELECT interrupt_id FROM queue WHERE command_id = ?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        stored
            .flatten()
            .map(|text| text.parse().context("invalid interrupt ID"))
            .transpose()
    }
}

fn interrupt_request(id: CommandId, conversation: ConversationId, target: CommandId) -> Request {
    Request::Submit(rexcode_protocol::CommandEnvelope {
        version: rexcode_protocol::PROTOCOL_VERSION,
        id,
        conversation,
        command: rexcode_protocol::Command::Interrupt { target },
    })
}
