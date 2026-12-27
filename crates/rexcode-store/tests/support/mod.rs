//! Shared fixtures. Each test binary uses only some of them.
#![allow(dead_code)]

use std::fs;
use std::num::NonZeroU128;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use rexcode_protocol::*;
use rexcode_store::Store;

pub struct TestDirectory(PathBuf);

impl TestDirectory {
    pub fn new() -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "rexcode-store-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path)?;
        Ok(Self(path))
    }

    pub fn database(&self) -> PathBuf {
        self.0.join("store.sqlite")
    }

    pub fn open(&self) -> Result<Store> {
        Store::open(self.database())
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        // Best effort: a leftover temporary directory must not fail a test.
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn value(number: u128) -> Result<NonZeroU128> {
    NonZeroU128::new(number).context("test IDs must be non-zero")
}

pub fn conversation(number: u128) -> Result<ConversationId> {
    Ok(ConversationId::new(value(number)?))
}

pub fn command_id(number: u128) -> Result<CommandId> {
    Ok(CommandId::new(value(number)?))
}

pub fn message_id(number: u128) -> Result<MessageId> {
    Ok(MessageId::new(value(number)?))
}

pub fn message(number: u128, text: &str) -> Result<Event> {
    Ok(Event::MessageAppended {
        message_id: message_id(number)?,
        text: text.to_owned(),
    })
}

pub fn send(conversation_number: u128, command: u128, text: &str) -> Result<CommandEnvelope> {
    Ok(CommandEnvelope {
        version: PROTOCOL_VERSION,
        id: command_id(command)?,
        conversation: conversation(conversation_number)?,
        command: Command::SendMessage {
            message_id: message_id(command)?,
            text: text.to_owned(),
        },
    })
}

pub fn outcome(command: u128, outcome: Outcome) -> Result<Event> {
    Ok(Event::OutcomeRecorded {
        command_id: command_id(command)?,
        outcome,
    })
}

/// The state a new subscriber reconstructs.
pub fn client_state(store: &Store, id: ConversationId) -> Result<ConversationState> {
    let mut client = ConversationState::new(id);
    client.resume(&store.replay(id, Sequence::START)?)?;
    Ok(client)
}

pub fn protocol_error<T>(result: Result<T>) -> Result<ProtocolError> {
    let Err(error) = result else {
        bail!("expected a protocol error, but the call succeeded");
    };
    error.downcast::<ProtocolError>()
}
