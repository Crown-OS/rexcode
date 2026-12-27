//! Durable SQLite implementation of the Rexcode journal contract.
//!
//! - Every mutation is one transaction; a rejected one leaves nothing behind.
//! - Command IDs are unique across all conversations, including after
//!   compaction. Message IDs are checked within their conversation.
//! - Only a snapshot written by [`Store::compact`] and the later events are
//!   kept. The current state is rebuilt from them when needed, and cached in
//!   memory between writes.
//! - Protocol violations are returned as [`ProtocolError`] inside the
//!   [`anyhow::Error`].

mod cache;
mod journal;
mod recovery;
mod schema;
pub use schema::SCHEMA_VERSION;

use std::path::Path;

use anyhow::{Context, Result};
use rexcode_protocol::{
    CommandEnvelope, ConversationId, Event, ProtocolError, Receipt, Replay, Sequence, Submission,
};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};

pub struct Store {
    connection: Connection,
    heads: cache::HeadCache,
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
        Ok(Self {
            connection,
            heads: cache::HeadCache::default(),
        })
    }

    /// Local provider handles are deliberately excluded from peer replay.
    pub fn session(&self, conversation: ConversationId, provider: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .connection
            .query_row(
                "SELECT session_id FROM provider_sessions WHERE conversation_id=?1 AND provider=?2",
                params![conversation.to_string(), provider],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn session_directory(
        &self,
        conversation: ConversationId,
        provider: &str,
    ) -> Result<Option<std::path::PathBuf>> {
        use rusqlite::OptionalExtension;
        use std::os::unix::ffi::OsStringExt;
        let path: Option<Vec<u8>> = self.connection.query_row(
            "SELECT cwd FROM provider_sessions WHERE conversation_id=?1 AND provider=?2 AND cwd IS NOT NULL",
            params![conversation.to_string(), provider], |row| row.get(0)
        ).optional()?;
        Ok(path.map(|bytes| std::ffi::OsString::from_vec(bytes).into()))
    }

    pub fn remember_session(
        &mut self,
        conversation: ConversationId,
        provider: &str,
        id: &str,
        directory: &Path,
    ) -> Result<()> {
        self.connection.execute(
            "INSERT INTO provider_sessions VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(conversation_id, provider) DO UPDATE SET session_id=excluded.session_id, cwd=excluded.cwd
             WHERE session_id <> excluded.session_id OR cwd IS NOT excluded.cwd",
            params![conversation.to_string(), provider, id, directory.as_os_str().as_encoded_bytes()],
        )?;
        Ok(())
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
        let transaction = write_transaction(&mut self.connection)?;
        let owner = journal::command_owner(&transaction, id)?;
        if owner
            .as_ref()
            .is_some_and(|owner| *owner != conversation.to_string())
        {
            return Err(ProtocolError::CommandIdConflict(id).into());
        }
        let mut head = self.heads.take(&transaction, conversation)?;
        if owner.is_some() {
            let record = head
                .command(id)
                .with_context(|| format!("command {id} is indexed but has no record"))?;
            if record.command != command {
                return Err(ProtocolError::CommandIdConflict(id).into());
            }
            let record = record.clone();
            self.heads.put(head);
            return Ok(Submission::Duplicate(record));
        }
        let event = Event::CommandAccepted {
            command_id: id,
            command,
        };
        let sequence = journal::record(&transaction, &mut head, event)?;
        transaction.commit()?;
        self.heads.put(head);
        Ok(Submission::Accepted(Receipt {
            command_id: id,
            sequence,
        }))
    }

    /// Validates an event against the conversation state and records it.
    pub fn append(&mut self, conversation: ConversationId, event: Event) -> Result<Sequence> {
        let transaction = write_transaction(&mut self.connection)?;
        let mut head = self.heads.take(&transaction, conversation)?;
        let sequence = journal::record(&transaction, &mut head, event)?;
        transaction.commit()?;
        self.heads.put(head);
        Ok(sequence)
    }

    /// Query the validated head without copying the transcript or replaying
    /// a hot conversation. The closure cannot retain a borrowed head.
    pub fn inspect<T>(
        &mut self,
        conversation: ConversationId,
        f: impl FnOnce(&rexcode_protocol::ConversationState) -> T,
    ) -> Result<T> {
        let transaction = write_transaction(&mut self.connection)?;
        let head = self.heads.take(&transaction, conversation)?;
        let value = f(&head);
        transaction.commit()?;
        self.heads.put(head);
        Ok(value)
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
        // Events are deleted below, so snapshot what the database holds.
        self.heads.remove(conversation);
        let transaction = write_transaction(&mut self.connection)?;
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
        // Recovery writes outcomes without updating cached states.
        self.heads.clear();
        let transaction = write_transaction(&mut self.connection)?;
        recovery::mark_pending_unresolved(&transaction)?;
        transaction.commit()?;
        Ok(())
    }
}

/// Takes the write lock up front, so reads inside cannot become stale.
fn write_transaction(connection: &mut Connection) -> Result<Transaction<'_>> {
    Ok(connection.transaction_with_behavior(TransactionBehavior::Immediate)?)
}
