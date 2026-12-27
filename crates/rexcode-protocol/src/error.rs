use std::fmt;

use crate::{CommandId, ConversationId, MessageId, ProtocolVersion, Sequence};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    UnsupportedVersion(ProtocolVersion),
    WrongConversation(ConversationId),
    CommandIdConflict(CommandId),
    UnknownCommand(CommandId),
    OutcomeAlreadyRecorded(CommandId),
    DuplicateMessage(MessageId),
    SequenceGap {
        expected: Sequence,
        found: Sequence,
    },
    SequenceExhausted,
    /// The requested position is newer than the available history.
    CursorAhead {
        head: Sequence,
        requested: Sequence,
    },
    StaleSnapshot {
        current: Sequence,
        snapshot: Sequence,
    },
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(v) => write!(f, "unsupported protocol version {}", v.0),
            Self::WrongConversation(id) => write!(f, "unexpected conversation {id}"),
            Self::CommandIdConflict(id) => write!(f, "command {id} reused with another payload"),
            Self::UnknownCommand(id) => write!(f, "unknown command {id}"),
            Self::OutcomeAlreadyRecorded(id) => write!(f, "command {id} already has an outcome"),
            Self::DuplicateMessage(id) => write!(f, "message {id} already exists"),
            Self::SequenceGap { expected, found } => {
                write!(f, "expected event {}, found {}", expected.0, found.0)
            }
            Self::SequenceExhausted => f.write_str("event sequence exhausted"),
            Self::CursorAhead { head, requested } => {
                write!(f, "cursor {} is ahead of head {}", requested.0, head.0)
            }
            Self::StaleSnapshot { current, snapshot } => {
                write!(f, "snapshot {} is older than {}", snapshot.0, current.0)
            }
        }
    }
}

impl std::error::Error for ProtocolError {}
