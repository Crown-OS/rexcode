//! Head states kept between writes, so an append does not replay the journal.
//!
//! A cached state always equals what [`journal::head_state`] would rebuild:
//!
//! - Commits by other connections change `PRAGMA data_version`, which discards
//!   every entry. Callers hold the write lock, so none can land after the check.
//! - Commits by this connection do not change it. The writer therefore takes a
//!   state out, and puts it back only once it matches what was committed. An
//!   error or rollback leaves no entry behind.

use std::collections::BTreeMap;

use anyhow::Result;
use rexcode_protocol::{ConversationId, ConversationState};
use rusqlite::Connection;

use crate::journal;

#[derive(Default)]
pub(crate) struct HeadCache {
    /// The `data_version` under which every entry was valid.
    data_version: Option<i64>,
    heads: BTreeMap<ConversationId, ConversationState>,
    /// Number of states rebuilt from the database.
    #[cfg(test)]
    rebuilds: usize,
}

impl HeadCache {
    /// Removes and returns the head, rebuilding it if it is not cached.
    ///
    /// `connection` must be inside a write transaction.
    pub(crate) fn take(
        &mut self,
        connection: &Connection,
        conversation: ConversationId,
    ) -> Result<ConversationState> {
        let version: i64 = connection
            .prepare_cached("PRAGMA data_version")?
            .query_row([], |row| row.get(0))?;
        if self.data_version != Some(version) {
            self.heads.clear();
            self.data_version = Some(version);
        }
        if let Some(head) = self.heads.remove(&conversation) {
            return Ok(head);
        }
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }
        journal::head_state(connection, conversation)
    }

    /// Returns a state that matches the database, after any commit succeeded.
    pub(crate) fn put(&mut self, head: ConversationState) {
        if self.heads.len() >= 32 {
            self.heads.pop_first();
        }
        self.heads.insert(head.conversation(), head);
    }

    /// For writes that do not maintain the cached state.
    pub(crate) fn remove(&mut self, conversation: ConversationId) {
        self.heads.remove(&conversation);
    }

    pub(crate) fn clear(&mut self) {
        self.heads.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::num::NonZeroU128;
    use std::path::PathBuf;

    use anyhow::{Context, Result};
    use rexcode_protocol::{
        Command, CommandEnvelope, CommandId, ConversationId, Event, MessageId, PROTOCOL_VERSION,
    };

    use crate::Store;

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new(name: &str) -> Result<Self> {
            let name = format!("rexcode-store-cache-{}-{name}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path)?;
            Ok(Self(path))
        }

        fn open(&self) -> Result<Store> {
            Store::open(self.0.join("store.sqlite"))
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

    fn conversation(number: u128) -> Result<ConversationId> {
        Ok(ConversationId::new(value(number)?))
    }

    /// Submits command `number` to conversation `number`.
    fn submit(store: &mut Store, number: u128) -> Result<()> {
        store.submit(CommandEnvelope {
            version: PROTOCOL_VERSION,
            id: CommandId::new(value(number)?),
            conversation: conversation(number)?,
            command: Command::SendMessage {
                message_id: MessageId::new(value(number)?),
                text: "hello".to_owned(),
            },
        })?;
        Ok(())
    }

    fn delta(store: &mut Store, number: u128) -> Result<()> {
        let event = Event::AssistantDelta {
            message_id: MessageId::new(value(number + 100)?),
            command_id: CommandId::new(value(number)?),
            text: "x".to_owned(),
        };
        store.append(conversation(number)?, event)?;
        Ok(())
    }

    #[test]
    fn streaming_rebuilds_each_conversation_once() -> Result<()> {
        let directory = TestDirectory::new("streaming")?;
        let mut store = directory.open()?;
        submit(&mut store, 1)?;
        submit(&mut store, 2)?;
        for _ in 0..200 {
            delta(&mut store, 1)?;
            delta(&mut store, 2)?;
        }
        submit(&mut store, 1)?; // A duplicate keeps the entry.
        delta(&mut store, 1)?;
        assert_eq!(store.heads.rebuilds, 2);
        Ok(())
    }

    #[test]
    fn only_a_commit_elsewhere_or_a_local_rewrite_forces_a_rebuild() -> Result<()> {
        let directory = TestDirectory::new("invalidation")?;
        let mut store = directory.open()?;
        let mut other = directory.open()?;
        submit(&mut store, 1)?;
        delta(&mut store, 1)?;
        assert_eq!(store.heads.rebuilds, 1);

        delta(&mut other, 1)?;
        delta(&mut store, 1)?;
        delta(&mut store, 1)?;
        assert_eq!(store.heads.rebuilds, 2);

        store.compact(conversation(1)?)?;
        delta(&mut store, 1)?;
        delta(&mut store, 1)?;
        assert_eq!(store.heads.rebuilds, 3);

        store.recover()?;
        assert!(delta(&mut store, 1).is_err()); // The outcome is now recorded.
        assert_eq!(store.heads.rebuilds, 4);
        Ok(())
    }
}
