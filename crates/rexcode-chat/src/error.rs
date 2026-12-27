use std::fmt;

use rexcode_protocol::{CommandId, ConversationId};

/// An edit was based on a revision that is no longer current.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub expected: u64,
    pub current: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatError {
    Conflict(Conflict),
    UnknownChat(ConversationId),
    ChatExists(ConversationId),
    UnknownItem(CommandId),
    /// The message was handed to the daemon and can no longer be edited.
    AlreadySent(CommandId),
    NotBlocked(CommandId),
    /// The conversation has no completed turn matching the request.
    NoCompletedTurn,
    NotDelegated(ConversationId),
    DelegationClosed(ConversationId),
    Empty,
}

impl fmt::Display for ChatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict(c) => write!(
                f,
                "revision conflict: expected {}, current {}",
                c.expected, c.current
            ),
            Self::UnknownChat(id) => write!(f, "unknown chat {id}"),
            Self::ChatExists(id) => write!(f, "chat {id} already exists"),
            Self::UnknownItem(id) => write!(f, "no queued message {id}"),
            Self::AlreadySent(id) => write!(f, "message {id} was already sent"),
            Self::NotBlocked(id) => write!(f, "message {id} is not blocked"),
            Self::NoCompletedTurn => f.write_str("no matching completed turn"),
            Self::NotDelegated(id) => write!(f, "chat {id} is not a delegated task"),
            Self::DelegationClosed(id) => write!(f, "delegated task {id} is closed"),
            Self::Empty => f.write_str("text must not be empty"),
        }
    }
}

impl std::error::Error for ChatError {}
