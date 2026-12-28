use crate::{Command, CommandId, ConversationId, MessageId, Outcome, ProtocolVersion};

/// Position in one conversation's event stream.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
pub struct Sequence(pub u64);

impl Sequence {
    /// The position before the first event.
    pub const START: Self = Self(0);
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Event {
    AssistantDelta {
        message_id: MessageId,
        command_id: CommandId,
        text: String,
    },
    CommandAccepted {
        command_id: CommandId,
        command: Command,
    },
    OutcomeRecorded {
        command_id: CommandId,
        outcome: Outcome,
    },
    BoundConversationCreated {
        title: String,
        binding: crate::ModelBinding,
    },
    ConversationCreated {
        title: String,
    },
    MessageAppended {
        message_id: MessageId,
        text: String,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EventEnvelope {
    pub version: ProtocolVersion,
    pub conversation: ConversationId,
    pub sequence: Sequence,
    pub event: Event,
}
