//! Durable SQLite implementation of the Rexcode journal contract.
//!
//! - Every mutation is one transaction; a rejected one leaves nothing behind.
//! - Command IDs are unique across all conversations, including after
//!   compaction. Message IDs are checked within their conversation.
//! - Only a snapshot written by [`Store::compact`] and the later events are
//!   kept. The current state is rebuilt from them when needed.
//! - Protocol violations are returned as [`ProtocolError`] inside the
//!   [`anyhow::Error`].

mod journal;
mod recovery;
mod schema;

use std::path::Path;

use anyhow::{Context, Result};
use rexcode_protocol::{
    CommandEnvelope, ConversationId, Event, ProtocolError, Receipt, Replay, Sequence, Submission,
};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};

pub struct Store {
    connection: Connection,
}

impl Store {
    /// Opens or creates the database and applies missing migrations.
    ///
    /// It does not recover; the host calls [`Store::recover`] once at startup.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let mut connection = Connection::open(path)
            .with_context(|| format!("cannot open store {}", path.display()))?;
        schema::configure(&connection)?;
        schema::migrate(&mut connection)?;
        Ok(Self { connection })
    }

    /// Records a command once. A returned receipt is already durable.
    pub fn submit(&mut self, command: CommandEnvelope) -> Result<Submission> {
        command.version.check()?;
        let CommandEnvelope {
            id,
            conversation,
            command,
            ..
        } = command;
        let transaction = self.write_transaction()?;
        let owner = journal::command_owner(&transaction, id)?;
        if owner
            .as_ref()
            .is_some_and(|owner| *owner != conversation.to_string())
        {
            return Err(ProtocolError::CommandIdConflict(id).into());
        }
        let mut head = journal::head_state(&transaction, conversation)?;
        if owner.is_some() {
            let record = head
                .command(id)
                .with_context(|| format!("command {id} is indexed but has no record"))?;
            if record.command != command {
                return Err(ProtocolError::CommandIdConflict(id).into());
            }
            return Ok(Submission::Duplicate(record.clone()));
        }
        let event = Event::CommandAccepted {
            command_id: id,
            command,
        };
        let sequence = journal::record(&transaction, &mut head, event)?;
        transaction.commit()?;
        Ok(Submission::Accepted(Receipt {
            command_id: id,
            sequence,
        }))
    }

    /// Validates an event against the conversation state and records it.
    pub fn append(&mut self, conversation: ConversationId, event: Event) -> Result<Sequence> {
        let transaction = self.write_transaction()?;
        let mut head = journal::head_state(&transaction, conversation)?;
        let sequence = journal::record(&transaction, &mut head, event)?;
        transaction.commit()?;
        Ok(sequence)
    }

    /// What a subscriber that last saw `after` needs to reach the head.
    pub fn replay(&self, conversation: ConversationId, after: Sequence) -> Result<Replay> {
        // One read transaction, so a concurrent compaction cannot split the view.
        let transaction = self.connection.unchecked_transaction()?;
        let compacted = journal::compacted_state(&transaction, conversation)?;
        let last: Option<i64> = transaction.query_row(
            "SELECT MAX(sequence) FROM events WHERE conversation_id = ?1",
            [conversation.to_string()],
            |row| row.get(0),
        )?;
        let head = last
            .map(u64::try_from)
            .transpose()?
            .map_or(compacted.through(), Sequence);
        if after > head {
            return Err(ProtocolError::CursorAhead {
                head,
                requested: after,
            }
            .into());
        }
        let events =
            journal::events_after(&transaction, conversation, after.max(compacted.through()))?;
        if after < compacted.through() {
            return Ok(Replay::Snapshot {
                snapshot: compacted.snapshot(),
                events,
            });
        }
        Ok(Replay::Events(events))
    }

    /// Replaces the conversation's events with a snapshot of its head.
    pub fn compact(&mut self, conversation: ConversationId) -> Result<()> {
        let transaction = self.write_transaction()?;
        let head = journal::head_state(&transaction, conversation)?;
        if head.through() == Sequence::START {
            return Ok(());
        }
        transaction.execute(
            "INSERT INTO snapshots (conversation_id, snapshot) VALUES (?1, ?2)
             ON CONFLICT (conversation_id) DO UPDATE SET snapshot = excluded.snapshot",
            params![
                conversation.to_string(),
                serde_json::to_string(&head.snapshot())?
            ],
        )?;
        transaction.execute(
            "DELETE FROM events WHERE conversation_id = ?1 AND sequence <= ?2",
            params![
                conversation.to_string(),
                journal::column_value(head.through())?
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Marks every command without an outcome as unresolved, so that it is not
    /// repeated automatically. Call at startup, before dispatching anything.
    pub fn recover(&mut self) -> Result<()> {
        let transaction = self.write_transaction()?;
        recovery::mark_pending_unresolved(&transaction)?;
        transaction.commit()?;
        Ok(())
    }

    /// Takes the write lock up front, so reads inside cannot become stale.
    fn write_transaction(&mut self) -> Result<Transaction<'_>> {
        Ok(self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }
}
