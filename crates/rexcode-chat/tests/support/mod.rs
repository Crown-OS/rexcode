//! An in-memory daemon built on the protocol's reference journal.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use rexcode_chat::{ChatStore, Transport, new_id};
use rexcode_protocol::*;
use tempfile::TempDir;

#[derive(Default)]
pub struct Daemon {
    journals: RefCell<BTreeMap<ConversationId, Journal>>,
    pub offline: Cell<bool>,
    /// Record the next message but lose the response.
    pub lose_response: Cell<bool>,
    pub interrupts: RefCell<Vec<CommandId>>,
}

impl Daemon {
    /// Texts of the accepted messages, in order.
    pub fn messages(&self, chat: ConversationId) -> Vec<String> {
        self.journals
            .borrow()
            .get(&chat)
            .map_or_else(Vec::new, |journal| {
                let messages = journal.head().messages();
                messages
                    .iter()
                    .map(|message| message.text.clone())
                    .collect()
            })
    }

    /// Ends the turn started by `command`, optionally with a reply.
    pub fn finish(
        &self,
        chat: ConversationId,
        command: CommandId,
        reply: Option<&str>,
        outcome: Outcome,
    ) -> Result<()> {
        let mut journals = self.journals.borrow_mut();
        let journal = journals.get_mut(&chat).context("no journal")?;
        if let Some(text) = reply {
            journal.append(Event::AssistantDelta {
                message_id: new_id()?.to_string().parse()?,
                command_id: command,
                text: text.into(),
            })?;
        }
        journal.append(Event::OutcomeRecorded {
            command_id: command,
            outcome,
        })?;
        Ok(())
    }
}

impl Transport for Daemon {
    fn send(&self, request: &Request) -> Result<Response> {
        ensure!(!self.offline.get(), "daemon offline");
        let mut journals = self.journals.borrow_mut();
        match request {
            Request::Subscribe {
                conversation,
                after,
                ..
            } => {
                let journal = journals
                    .entry(*conversation)
                    .or_insert_with(|| Journal::new(*conversation));
                Ok(Response::Replay(journal.replay_after(*after)?))
            }
            Request::Submit(envelope) => {
                let journal = journals
                    .entry(envelope.conversation)
                    .or_insert_with(|| Journal::new(envelope.conversation));
                let submission = journal.submit(envelope.clone())?;
                if matches!(submission, Submission::Accepted(_)) {
                    match &envelope.command {
                        Command::CreateBoundConversation { title, binding } => {
                            journal.append(Event::BoundConversationCreated {
                                title: title.clone(),
                                binding: binding.clone(),
                            })?;
                            journal.append(Event::OutcomeRecorded {
                                command_id: envelope.id,
                                outcome: Outcome::Succeeded,
                            })?;
                        }
                        Command::CreateConversation { title } => {
                            journal.append(Event::ConversationCreated {
                                title: title.clone(),
                            })?;
                            journal.append(Event::OutcomeRecorded {
                                command_id: envelope.id,
                                outcome: Outcome::Succeeded,
                            })?;
                        }
                        Command::SendMessage { message_id, text }
                        | Command::ContinueFork {
                            message_id, text, ..
                        } => {
                            journal.append(Event::MessageAppended {
                                message_id: *message_id,
                                text: text.clone(),
                            })?;
                            ensure!(!self.lose_response.replace(false), "connection lost");
                        }
                        Command::Interrupt { target } => {
                            self.interrupts.borrow_mut().push(*target);
                        }
                    }
                }
                Ok(Response::Submitted(submission))
            }
        }
    }
}

pub fn store() -> Result<(TempDir, ChatStore)> {
    let directory = tempfile::tempdir()?;
    let store = ChatStore::open(directory.path().join("chat.sqlite3"))?;
    Ok((directory, store))
}

pub fn chat(store: &mut ChatStore, title: &str) -> Result<ConversationId> {
    let id: ConversationId = new_id()?.to_string().parse()?;
    store.create(id, title)?;
    Ok(id)
}
