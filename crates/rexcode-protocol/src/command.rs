use crate::{CommandId, ConversationId, MessageId, ProtocolVersion, Sequence};

/// Pin a chat to the configured host provider. Never starts another provider.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ModelBinding {
    pub provider: String,
    pub model: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Optional local binding. Legacy chats follow the daemon default.
    CreateBoundConversation {
        title: String,
        binding: ModelBinding,
    },
    CreateConversation {
        title: String,
    },
    SendMessage {
        message_id: MessageId,
        text: String,
    },
    /// First turn of a fork. Keep the inherited prompt out of the new message.
    ContinueFork {
        message_id: MessageId,
        text: String,
        history: String,
    },
    Interrupt {
        target: CommandId,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CommandEnvelope {
    pub version: ProtocolVersion,
    pub id: CommandId,
    pub conversation: ConversationId,
    pub command: Command,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Submit(CommandEnvelope),
    /// `after` is the last acknowledged sequence, or [`Sequence::START`].
    Subscribe {
        version: ProtocolVersion,
        conversation: ConversationId,
        after: Sequence,
    },
}

/// Proof that the host recorded a command. It says nothing about the result.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub command_id: CommandId,
    /// Position of the event that accepted the command.
    pub sequence: Sequence,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    Failed(Failure),
    Cancelled,
    /// The action may have completed. Reconcile it or ask the user; do not
    /// repeat it automatically. A definite outcome may replace this one.
    Unresolved {
        reason: String,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CommandRecord {
    pub command: Command,
    pub receipt: Receipt,
    /// `None` while no outcome has been recorded.
    pub outcome: Option<Outcome>,
}

impl CommandRecord {
    pub(crate) fn accepts(&self, next: &Outcome) -> bool {
        match self.outcome {
            None => true,
            Some(Outcome::Unresolved { .. }) => !matches!(next, Outcome::Unresolved { .. }),
            Some(_) => false,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Submission {
    /// Newly recorded; the host may dispatch it once the receipt is persisted.
    Accepted(Receipt),
    /// Already recorded; the host must not dispatch it because of this request.
    Duplicate(CommandRecord),
}
