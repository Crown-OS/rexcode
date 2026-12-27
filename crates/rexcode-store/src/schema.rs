//! Connection settings and schema migrations.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, TransactionBehavior};

/// Applied in order. `PRAGMA user_version` counts those already applied, so
/// released entries must never be edited or reordered.
const MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE snapshots (
        conversation_id TEXT PRIMARY KEY,
        snapshot TEXT NOT NULL
    ) STRICT, WITHOUT ROWID;

    CREATE TABLE events (
        conversation_id TEXT NOT NULL,
        sequence INTEGER NOT NULL,
        envelope TEXT NOT NULL,
        PRIMARY KEY (conversation_id, sequence)
    ) STRICT, WITHOUT ROWID;

    -- Kept through compaction: it keeps command IDs unique across conversations.
    CREATE TABLE commands (
        command_id TEXT PRIMARY KEY,
        conversation_id TEXT NOT NULL,
        sequence INTEGER NOT NULL,
        pending INTEGER NOT NULL
    ) STRICT, WITHOUT ROWID;

    CREATE INDEX pending_commands ON commands (conversation_id, sequence)
        WHERE pending = 1;
",
    "
    CREATE TABLE provider_sessions (
        conversation_id TEXT NOT NULL,
        provider TEXT NOT NULL,
        session_id TEXT NOT NULL,
        PRIMARY KEY (conversation_id, provider)
    ) STRICT, WITHOUT ROWID;
",
    "ALTER TABLE provider_sessions ADD COLUMN cwd BLOB;",
];

pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

pub(crate) fn configure(connection: &Connection) -> Result<()> {
    connection.busy_timeout(Duration::from_secs(5))?;
    let mode: String = connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if mode != "wal" {
        bail!("the store requires WAL journaling, but SQLite selected {mode}");
    }
    // A receipt must survive power loss before its command is dispatched.
    connection.execute_batch("PRAGMA synchronous = FULL")?;
    Ok(())
}

pub(crate) fn migrate(connection: &mut Connection) -> Result<()> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = transaction.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let applied = usize::try_from(version).context("negative schema version")?;
    let Some(missing) = MIGRATIONS.get(applied..) else {
        bail!(
            "store schema {applied} is newer than the supported schema {}",
            MIGRATIONS.len()
        );
    };
    for migration in missing {
        transaction.execute_batch(migration)?;
    }
    transaction.pragma_update(None, "user_version", i64::try_from(MIGRATIONS.len())?)?;
    transaction.commit()?;
    Ok(())
}
