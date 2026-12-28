//! Command and event contracts shared by Rexcode clients and the daemon.
//!
//! Local sockets carry one JSON request or response per line.
//!
//! - The sender allocates durable IDs and reuses them when retrying.
//! - A [`Receipt`] means the command was recorded, not that it ran. The host
//!   must persist it before dispatch. An [`Outcome`] is recorded separately.
//! - Events are ordered per conversation, starting at sequence 1.
//! - A subscriber behind the compaction point receives a [`Snapshot`] followed
//!   by the retained events.

mod command;
mod error;
mod event;
mod id;
mod journal;
mod state;

pub use command::{
    Command, CommandEnvelope, CommandRecord, Failure, ModelBinding, Outcome, Receipt, Request,
    Submission,
};
pub use error::ProtocolError;
pub use event::{Event, EventEnvelope, Sequence};
pub use id::{CommandId, ConversationId, MessageId, ParseIdError};
pub use journal::Journal;
pub use state::{Applied, ConversationState, Message, Replay, Snapshot};

/// Version carried by every command, event and snapshot.
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion(1);

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtocolVersion(pub u16);

impl ProtocolVersion {
    /// Only an exact match is supported.
    pub fn check(self) -> Result<(), ProtocolError> {
        if self == PROTOCOL_VERSION {
            Ok(())
        } else {
            Err(ProtocolError::UnsupportedVersion(self))
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Response {
    Submitted(Submission),
    Replay(Replay),
    Error(String),
}
