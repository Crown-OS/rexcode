use std::time::Duration;

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, TransactionBehavior};

/// Applied in order; released entries must never change.
const MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE chats (
        id TEXT PRIMARY KEY,
        title TEXT NOT NULL,
        pinned INTEGER NOT NULL DEFAULT 0,
        archived INTEGER NOT NULL DEFAULT 0,
        forked_from TEXT,
        forked_turn TEXT
    ) STRICT;

    CREATE TABLE drafts (
        chat TEXT PRIMARY KEY REFERENCES chats (id),
        revision INTEGER NOT NULL,
        text TEXT NOT NULL
    ) STRICT;

    CREATE TABLE queue (
        command_id TEXT PRIMARY KEY,
        chat TEXT NOT NULL REFERENCES chats (id),
        position INTEGER NOT NULL,
        revision INTEGER NOT NULL,
        text TEXT NOT NULL,
        phase TEXT NOT NULL,
        reason TEXT,
        interrupt_id TEXT
    ) STRICT;

    CREATE INDEX queue_order ON queue (chat, position);

    CREATE TABLE history (
        chat TEXT NOT NULL REFERENCES chats (id),
        message_id TEXT NOT NULL,
        position INTEGER NOT NULL,
        assistant INTEGER NOT NULL,
        text TEXT NOT NULL,
        -- Copied by a fork, so the chat's own journal does not hold it.
        inherited INTEGER NOT NULL,
        PRIMARY KEY (chat, message_id)
    ) STRICT;

    CREATE TABLE delegations (
        child TEXT PRIMARY KEY REFERENCES chats (id),
        parent TEXT NOT NULL REFERENCES chats (id),
        task TEXT NOT NULL,
        status TEXT NOT NULL,
        result TEXT
    ) STRICT;
",
    "CREATE INDEX history_order ON history(chat, position);",
];

pub(crate) fn prepare(connection: &mut Connection) -> Result<()> {
    connection.busy_timeout(Duration::from_secs(5))?;
    let mode: String = connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if mode != "wal" {
        bail!("the chat store requires WAL journaling, but SQLite selected {mode}");
    }
    connection.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON")?;

    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = transaction.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let applied = usize::try_from(version).context("negative schema version")?;
    let Some(missing) = MIGRATIONS.get(applied..) else {
        bail!("chat store schema {applied} is newer than supported");
    };
    for migration in missing {
        transaction.execute_batch(migration)?;
    }
    transaction.pragma_update(None, "user_version", i64::try_from(MIGRATIONS.len())?)?;
    transaction.commit()?;
    Ok(())
}
