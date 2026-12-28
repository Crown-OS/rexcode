use std::collections::{BTreeMap, HashMap, HashSet};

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

/// Keep only the ordered rows on the wire. Rebuild the indexes once on load.
#[derive(serde::Serialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(transparent)]
struct Messages {
    rows: Vec<Message>,
    #[serde(skip)]
    ids: HashSet<MessageId>,
    #[serde(skip)]
    replies: HashMap<CommandId, usize>,
}

impl<'de> serde::Deserialize<'de> for Messages {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Vec::<Message>::deserialize(d).map(Self::from)
    }
}

impl From<Vec<Message>> for Messages {
    fn from(rows: Vec<Message>) -> Self {
        let ids = rows.iter().map(|m| m.id).collect();
        let replies = rows
            .iter()
            .enumerate()
            .filter_map(|(i, m)| m.reply_to.map(|id| (id, i)))
            .collect();
        Self { rows, ids, replies }
    }
}

impl Messages {
    fn push(
        &mut self,
        id: MessageId,
        reply_to: Option<CommandId>,
        text: &str,
    ) -> Result<(), ProtocolError> {
        if !self.ids.insert(id) {
            return Err(ProtocolError::DuplicateMessage(id));
        }
        if let Some(command) = reply_to {
            self.replies.insert(command, self.rows.len());
        }
        self.rows.push(Message {
            id,
            reply_to,
            text: text.to_owned(),
        });
        Ok(())
    }
}

/// The result of folding a conversation's events in order.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConversationState {
    conversation: ConversationId,
    through: Sequence,
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding: Option<crate::ModelBinding>,
    messages: Box<Messages>,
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
            binding: None,
            messages: Box::default(),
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

    pub fn binding(&self) -> Option<&crate::ModelBinding> {
        self.binding.as_ref()
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn contains_message(&self, id: MessageId) -> bool {
        self.messages.ids.contains(&id)
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages.rows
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
                if let Some(&index) = self.messages.replies.get(command_id) {
                    let message = &mut self.messages.rows[index];
                    if message.id != *message_id {
                        return Err(ProtocolError::CommandIdConflict(*command_id));
                    }
                    message.text.push_str(text);
                } else {
                    self.messages.push(*message_id, Some(*command_id), text)?;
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
            Event::BoundConversationCreated { title, binding } => {
                self.title = Some(title.clone());
                self.binding = Some(binding.clone());
            }
            Event::MessageAppended { message_id, text } => {
                self.messages.push(*message_id, None, text)?;
            }
        }
        self.through = envelope.sequence;
        Ok(Applied::Changed)
    }

    /// Applies a reconnect response as a whole. On error the state is unchanged.
    pub fn resume(&mut self, replay: &Replay) -> Result<(), ProtocolError> {
        // A single apply is already atomic. Avoid cloning the whole transcript
        // for idle subscriptions and incremental single-event updates.
        if let Replay::Events(events) = replay {
            match events.as_slice() {
                [] => return Ok(()),
                [event] => return self.apply(event).map(|_| ()),
                _ => {}
            }
        }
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
