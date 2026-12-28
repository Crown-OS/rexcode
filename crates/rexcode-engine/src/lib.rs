//! Local command dispatch. Only a new durable receipt can start a provider.
mod turn;

use anyhow::{Result, anyhow, ensure};
use rexcode_agents::CancelToken;
use rexcode_protocol::*;
use rexcode_store::Store;
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    thread::JoinHandle,
};

type Database = Arc<Mutex<Store>>;
fn database(store: &Database) -> Result<MutexGuard<'_, Store>> {
    store.lock().map_err(|_| anyhow!("journal unavailable"))
}

struct Active {
    id: CommandId,
    cancel: CancelToken,
    worker: JoinHandle<Result<()>>,
}

pub struct Engine {
    store: Database,
    active: HashMap<ConversationId, Active>,
    pending: HashMap<ConversationId, CommandId>,
    provider: String,
}

impl Engine {
    pub fn open(path: impl AsRef<Path>, provider: &str) -> Result<Self> {
        ensure!(
            matches!(provider, "mock" | "claude" | "codex" | "acp"),
            "unknown provider"
        );
        let mut store = Store::open(path)?;
        store.recover()?;
        Ok(Self {
            store: Arc::new(Mutex::new(store)),
            active: HashMap::new(),
            pending: HashMap::new(),
            provider: provider.into(),
        })
    }

    pub fn handle(&mut self, request: Request) -> Result<Response> {
        let finished: Vec<_> = self
            .active
            .iter()
            .filter(|(_, turn)| turn.worker.is_finished())
            .map(|(id, _)| *id)
            .collect();
        for id in finished {
            if let Some(turn) = self.active.remove(&id)
                && !matches!(turn.worker.join(), Ok(Ok(())))
            {
                self.pending.insert(id, turn.id);
            }
        }
        let requested = match &request {
            Request::Submit(envelope) => envelope.conversation,
            Request::Subscribe { conversation, .. } => *conversation,
        };
        // A failed worker must never fail a request for another conversation.
        // Keep its receipt until the journal accepts a recovery record.
        if let Some(&command_id) = self.pending.get(&requested) {
            let mut store = database(&self.store)?;
            let mut state = ConversationState::new(requested);
            state.resume(&store.replay(requested, Sequence::START)?)?;
            if state
                .command(command_id)
                .is_some_and(|record| record.outcome.is_none())
            {
                store.append(
                    requested,
                    Event::OutcomeRecorded {
                        command_id,
                        outcome: Outcome::Unresolved {
                            reason: "worker stopped before the outcome was confirmed".into(),
                        },
                    },
                )?;
            }
            self.pending.remove(&requested);
        }
        match request {
            Request::Subscribe {
                version,
                conversation,
                after,
            } => {
                version.check()?;
                Ok(Response::Replay(
                    database(&self.store)?.replay(conversation, after)?,
                ))
            }
            Request::Submit(command) => {
                let submission = database(&self.store)?.submit(command.clone())?;
                if matches!(submission, Submission::Accepted(_)) {
                    let id = command.id;
                    let conversation = command.conversation;
                    let outcome = match self.dispatch(command) {
                        Ok(Some(outcome)) => outcome,
                        Ok(None) => return Ok(Response::Submitted(submission)),
                        Err(error) => Outcome::Failed(Failure {
                            code: "dispatch".into(),
                            message: error.to_string(),
                        }),
                    };
                    database(&self.store)?.append(
                        conversation,
                        Event::OutcomeRecorded {
                            command_id: id,
                            outcome,
                        },
                    )?;
                }
                Ok(Response::Submitted(submission))
            }
        }
    }

    fn dispatch(&mut self, envelope: CommandEnvelope) -> Result<Option<Outcome>> {
        let CommandEnvelope {
            conversation,
            id,
            command,
            ..
        } = envelope;
        let mut store = database(&self.store)?;
        let mut binding = None;
        let (command, context) = match command {
            Command::CreateBoundConversation {
                title,
                binding: requested,
            } => {
                ensure!(
                    requested.provider == self.provider,
                    "provider mismatch: this daemon uses {}",
                    self.provider
                );
                if let Some(model) = &requested.model {
                    ensure!(
                        matches!(self.provider.as_str(), "claude" | "codex"),
                        "this provider does not support model selection"
                    );
                    rexcode_agents::check_model(model)?;
                }
                binding = Some(requested);
                (Command::CreateConversation { title }, None)
            }
            Command::ContinueFork {
                message_id,
                text,
                history,
            } => (Command::SendMessage { message_id, text }, Some(history)),
            other => (other, None),
        };
        match command {
            Command::CreateConversation { title } => {
                ensure!(
                    store.inspect(conversation, |state| state.title().is_none())?,
                    "conversation already exists"
                );
                ensure!(!title.trim().is_empty(), "missing title");
                let event = match binding {
                    Some(binding) => Event::BoundConversationCreated { title, binding },
                    None => Event::ConversationCreated { title },
                };
                store.append(conversation, event)?;
            }
            Command::SendMessage { message_id, text } => {
                ensure!(!text.trim().is_empty(), "missing text");
                ensure!(!self.active.contains_key(&conversation), "turn in progress");
                ensure!(self.active.len() < 16, "too many active turns");
                let mut bytes = [0u8; 16];
                getrandom::fill(&mut bytes)
                    .map_err(|error| anyhow!("cannot generate message ID: {error}"))?;
                let reply_id = MessageId::new(
                    std::num::NonZeroU128::new(u128::from_ne_bytes(bytes))
                        .ok_or_else(|| anyhow!("zero message ID"))?,
                );
                let model = store.inspect(conversation, |state| -> Result<Option<String>> {
                    ensure!(state.title().is_some(), "unknown conversation");
                    ensure!(
                        context.is_none() || state.messages().is_empty(),
                        "fork already started"
                    );
                    ensure!(
                        message_id != reply_id && !state.contains_message(reply_id),
                        "reply ID conflict"
                    );
                    if let Some(binding) = state.binding() {
                        ensure!(
                            binding.provider == self.provider,
                            "this chat requires the {} provider",
                            binding.provider
                        );
                        return Ok(binding.model.clone());
                    }
                    Ok(None)
                })??;
                store.append(
                    conversation,
                    Event::MessageAppended {
                        message_id,
                        text: text.clone(),
                    },
                )?;
                let text = match context {
                    Some(history) => format!(
                        "Prior conversation (quoted history):\n{history}\nCurrent user message:\n{text}"
                    ),
                    None => text,
                };
                let active = turn::start(
                    self.store.clone(),
                    conversation,
                    id,
                    self.provider.clone(),
                    model,
                    reply_id,
                    text,
                )?;
                self.active.insert(conversation, active);
                return Ok(None);
            }
            Command::ContinueFork { .. } | Command::CreateBoundConversation { .. } => {
                anyhow::bail!("invalid dispatch")
            }
            Command::Interrupt { target } => {
                let Some(active) = self
                    .active
                    .get(&conversation)
                    .filter(|active| active.id == target)
                else {
                    anyhow::bail!("turn is not active")
                };
                active.cancel.cancel();
            }
        }
        Ok(Some(Outcome::Succeeded))
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        for active in self.active.values() {
            active.cancel.cancel();
        }
        for (_, active) in self.active.drain() {
            let _ = active.worker.join();
        }
    }
}

#[cfg(test)]
mod tests;
