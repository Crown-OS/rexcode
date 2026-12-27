use std::collections::BTreeMap;

use crate::{
    CommandId, CommandRecord, ConversationId, Event, EventEnvelope, MessageId, PROTOCOL_VERSION,
    ProtocolError, ProtocolVersion, Receipt, Sequence,
};

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub reply_to: Option<CommandId>,
    pub id: MessageId,
    pub text: String,
}

/// The result of folding a conversation's events in order.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConversationState {
    conversation: ConversationId,
    through: Sequence,
    title: Option<String>,
    messages: Vec<Message>,
    commands: BTreeMap<CommandId, CommandRecord>,
}

/// State at a position. It retains command records so that compaction does not
/// lose receipts, outcomes or duplicate detection.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub version: ProtocolVersion,
    pub state: ConversationState,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Replay {
    Events(Vec<EventEnvelope>),
    /// Replace local state with the snapshot, then apply the events.
    Snapshot {
        snapshot: Snapshot,
        events: Vec<EventEnvelope>,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    Changed,
    /// The position was already applied, so the event was ignored.
    Duplicate,
}

impl ConversationState {
    pub fn new(conversation: ConversationId) -> Self {
        Self {
            conversation,
            through: Sequence::START,
            title: None,
            messages: Vec::new(),
            commands: BTreeMap::new(),
        }
    }

    pub fn conversation(&self) -> ConversationId {
        self.conversation
    }

    /// The last applied position, used as the reconnect cursor.
    pub fn through(&self) -> Sequence {
        self.through
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub fn command(&self, id: CommandId) -> Option<&CommandRecord> {
        self.commands.get(&id)
    }

    pub(crate) fn next_sequence(&self) -> Result<Sequence, ProtocolError> {
        let next = self.through.0.checked_add(1);
        next.map(Sequence).ok_or(ProtocolError::SequenceExhausted)
    }

    /// Applies the next event. On error the state is unchanged.
    pub fn apply(&mut self, envelope: &EventEnvelope) -> Result<Applied, ProtocolError> {
        envelope.version.check()?;
        if envelope.conversation != self.conversation {
            return Err(ProtocolError::WrongConversation(envelope.conversation));
        }
        if envelope.sequence <= self.through {
            return Ok(Applied::Duplicate);
        }
        let expected = self.next_sequence()?;
        if envelope.sequence != expected {
            return Err(ProtocolError::SequenceGap {
                expected,
                found: envelope.sequence,
            });
        }

        match &envelope.event {
            Event::AssistantDelta {
                message_id,
                command_id,
                text,
            } => {
                let record = self
                    .commands
                    .get(command_id)
                    .ok_or(ProtocolError::UnknownCommand(*command_id))?;
                if record.outcome.is_some() {
                    return Err(ProtocolError::OutcomeAlreadyRecorded(*command_id));
                }
                if let Some(message) = self
                    .messages
                    .iter_mut()
                    .rev()
                    .find(|message| message.reply_to == Some(*command_id))
                {
                    if message.id != *message_id {
                        return Err(ProtocolError::CommandIdConflict(*command_id));
                    }
                    message.text.push_str(text);
                } else {
                    let id = *message_id;
                    if self.messages.iter().any(|message| message.id == id) {
                        return Err(ProtocolError::DuplicateMessage(id));
                    }
                    self.messages.push(Message {
                        id,
                        reply_to: Some(*command_id),
                        text: text.clone(),
                    });
                }
            }
            Event::CommandAccepted {
                command_id,
                command,
            } => {
                if self.commands.contains_key(command_id) {
                    return Err(ProtocolError::CommandIdConflict(*command_id));
                }
                let record = CommandRecord {
                    command: command.clone(),
                    receipt: Receipt {
                        command_id: *command_id,
                        sequence: envelope.sequence,
                    },
                    outcome: None,
                };
                self.commands.insert(*command_id, record);
            }
            Event::OutcomeRecorded {
                command_id,
                outcome,
            } => {
                let record = self
                    .commands
                    .get_mut(command_id)
                    .ok_or(ProtocolError::UnknownCommand(*command_id))?;
                if !record.accepts(outcome) {
                    return Err(ProtocolError::OutcomeAlreadyRecorded(*command_id));
                }
                record.outcome = Some(outcome.clone());
            }
            Event::ConversationCreated { title } => self.title = Some(title.clone()),
            Event::MessageAppended { message_id, text } => {
                if self.messages.iter().any(|m| m.id == *message_id) {
                    return Err(ProtocolError::DuplicateMessage(*message_id));
                }
                self.messages.push(Message {
                    reply_to: None,
                    id: *message_id,
                    text: text.clone(),
                });
            }
        }
        self.through = envelope.sequence;
        Ok(Applied::Changed)
    }

    /// Applies a reconnect response as a whole. On error the state is unchanged.
    pub fn resume(&mut self, replay: &Replay) -> Result<(), ProtocolError> {
        let (mut next, events) = match replay {
            Replay::Events(events) => (self.clone(), events),
            Replay::Snapshot { snapshot, events } => {
                snapshot.version.check()?;
                let state = &snapshot.state;
                if state.conversation != self.conversation {
                    return Err(ProtocolError::WrongConversation(state.conversation));
                }
                if state.through < self.through {
                    return Err(ProtocolError::StaleSnapshot {
                        current: self.through,
                        snapshot: state.through,
                    });
                }
                (state.clone(), events)
            }
        };
        for event in events {
            next.apply(event)?;
        }
        *self = next;
        Ok(())
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            version: PROTOCOL_VERSION,
            state: self.clone(),
        }
    }
}
