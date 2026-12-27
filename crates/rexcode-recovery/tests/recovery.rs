use std::fs;
use std::num::NonZeroU128;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use anyhow::{Context, Result};
use rexcode_protocol::*;
use rexcode_recovery::{JOURNAL_NAME, Migration, backup, migrate, restore, verify};
use rexcode_store::Store;
use rexcoded::Instance;
use rusqlite::Connection;
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        fs::create_dir(&state)?;
        Ok(Self { root, state })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn journal(&self) -> PathBuf {
        self.state.join(JOURNAL_NAME)
    }

    fn open(&self) -> Result<Store> {
        Store::open(self.journal())
    }

    fn send(&self, number: u128) -> Result<()> {
        send(&mut self.open()?, number)
    }
}

fn number(value: u128) -> Result<NonZeroU128> {
    NonZeroU128::new(value).context("test IDs must be non-zero")
}

fn send(store: &mut Store, value: u128) -> Result<()> {
    store.submit(CommandEnvelope {
        version: PROTOCOL_VERSION,
        id: CommandId::new(number(value)?),
        conversation: ConversationId::new(number(1)?),
        command: Command::SendMessage {
            message_id: MessageId::new(number(value)?),
            text: format!("message {value}"),
        },
    })?;
    Ok(())
}

/// The number of events in the test conversation.
fn events(journal: &Path) -> Result<i64> {
    let connection = Connection::open(journal)?;
    Ok(connection.query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))?)
}

fn mode(path: &Path) -> Result<u32> {
    Ok(fs::metadata(path)?.permissions().mode() & 0o777)
}

#[test]
fn backs_up_a_live_store_and_restores_it() -> Result<()> {
    let fixture = Fixture::new()?;
    let copy = fixture.path("copy.sqlite3");
    let mut store = fixture.open()?;
    send(&mut store, 1)?;
    // The store stays open, so the event is still in its write-ahead log.
    backup(&fixture.state, &copy)?;
    send(&mut store, 2)?;
    drop(store);

    assert_eq!(mode(&copy)?, 0o600);
    verify(&copy)?;
    let rollback = restore(&fixture.state, &copy)?.context("no rollback")?;
    assert_eq!(events(&fixture.journal())?, 1);
    assert_eq!(events(&rollback.join(JOURNAL_NAME))?, 2);

    // Rolling the restore back uses the same operation.
    restore(&fixture.state, &rollback.join(JOURNAL_NAME))?;
    assert_eq!(events(&fixture.journal())?, 2);
    Ok(())
}

#[test]
fn backs_up_compacted_conversations() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut store = fixture.open()?;
    send(&mut store, 1)?;
    store.compact(ConversationId::new(number(1)?))?;
    drop(store);
    let copy = fixture.path("copy");
    backup(&fixture.state, &copy)?;
    verify(&copy)
}

#[test]
fn never_overwrites_a_backup() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.send(1)?;
    let copy = fixture.path("copy");
    fs::write(&copy, "keep")?;
    assert!(backup(&fixture.state, &copy).is_err());
    assert_eq!(fs::read_to_string(&copy)?, "keep");

    let other = fixture.path("other");
    fs::write(fixture.path("other-wal"), "stale")?;
    assert!(backup(&fixture.state, &other).is_err());
    assert!(!other.exists());
    Ok(())
}

#[test]
fn publishes_nothing_when_verification_fails() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.send(1)?;
    Connection::open(fixture.journal())?.execute("UPDATE events SET envelope = 'broken'", [])?;
    let copy = fixture.path("copy");
    assert!(backup(&fixture.state, &copy).is_err());
    assert!(!copy.exists());
    // Only the state directory remains: no staging files.
    assert_eq!(fs::read_dir(fixture.root.path())?.count(), 1);
    Ok(())
}

#[test]
fn rejects_unusable_backups_without_touching_the_journal() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.send(1)?;
    let original = fs::read(fixture.journal())?;

    let garbage = fixture.path("garbage");
    fs::write(&garbage, "not a database".repeat(100))?;
    let empty = fixture.path("empty");
    fs::write(&empty, "")?;
    let newer = fixture.path("newer");
    backup(&fixture.state, &newer)?;
    Connection::open(&newer)?.pragma_update(None, "user_version", 99)?;
    let foreign = fixture.path("foreign");
    Connection::open(&foreign)?.execute_batch("CREATE TABLE other (value TEXT)")?;

    for source in [garbage, empty, newer, foreign, fixture.path("missing")] {
        assert!(verify(&source).is_err(), "verified {source:?}");
        assert!(
            restore(&fixture.state, &source).is_err(),
            "restored {source:?}"
        );
    }
    assert_eq!(fs::read(fixture.journal())?, original);
    Ok(())
}

#[test]
fn restore_does_not_apply_a_stale_log() -> Result<()> {
    let old = Fixture::new()?;
    old.send(1)?;
    let copy = old.path("copy");
    backup(&old.state, &copy)?;

    // Copy a running store's files, as a crashed daemon would leave them.
    let crashed = Fixture::new()?;
    let mut store = old.open()?;
    send(&mut store, 2)?;
    send(&mut store, 3)?;
    for suffix in ["", "-wal"] {
        let name = format!("{JOURNAL_NAME}{suffix}");
        fs::copy(old.state.join(&name), crashed.state.join(&name))?;
    }
    drop(store);

    let rollback = restore(&crashed.state, &copy)?.context("no rollback")?;
    assert!(!crashed.state.join(format!("{JOURNAL_NAME}-wal")).exists());
    assert_eq!(events(&crashed.journal())?, 1);
    assert_eq!(events(&rollback.join(JOURNAL_NAME))?, 3);
    Ok(())
}

#[test]
fn restores_over_a_damaged_journal_and_into_a_new_directory() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.send(1)?;
    let copy = fixture.path("copy");
    backup(&fixture.state, &copy)?;

    let damaged = "damaged".repeat(1000);
    fs::write(fixture.journal(), &damaged)?;
    let rollback = restore(&fixture.state, &copy)?.context("no rollback")?;
    assert_eq!(fs::read_to_string(rollback.join(JOURNAL_NAME))?, damaged);
    assert_eq!(events(&fixture.journal())?, 1);

    let fresh = fixture.path("fresh");
    assert_eq!(restore(&fresh, &copy)?, None);
    assert_eq!(mode(&fresh)?, 0o700);
    assert_eq!(mode(&fresh.join(JOURNAL_NAME))?, 0o600);
    assert_eq!(events(&fresh.join(JOURNAL_NAME))?, 1);
    Ok(())
}

#[test]
fn refuses_to_change_the_journal_while_the_daemon_runs() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.send(1)?;
    let copy = fixture.path("copy");
    let instance = Instance::acquire(&fixture.path("run"), &fixture.state)?;
    backup(&fixture.state, &copy)?;
    assert!(restore(&fixture.state, &copy).is_err());
    assert!(migrate(&fixture.state).is_err());
    drop(instance);
    restore(&fixture.state, &copy)?;
    Ok(())
}

#[test]
fn migrates_only_an_outdated_schema_and_keeps_the_original() -> Result<()> {
    let fixture = Fixture::new()?;
    assert!(migrate(&fixture.state).is_err());
    fs::write(fixture.journal(), "")?;
    let Migration::Upgraded { from, rollback } = migrate(&fixture.state)? else {
        anyhow::bail!("expected an upgrade");
    };
    assert_eq!(from, 0);
    assert_eq!(fs::metadata(rollback.join(JOURNAL_NAME))?.len(), 0);
    // Fails if the store gains a migration that this crate does not know.
    fixture.send(1)?;
    assert_eq!(migrate(&fixture.state)?, Migration::AlreadyCurrent);

    Connection::open(fixture.journal())?.pragma_update(None, "user_version", 99)?;
    assert!(migrate(&fixture.state).is_err());
    Ok(())
}

#[test]
fn command_line_backs_up_and_restores() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.send(1)?;
    let copy = fixture.path("copy");
    let run = |words: &[&str]| -> Result<bool> {
        Ok(Process::new(env!("CARGO_BIN_EXE_rexcode-recovery"))
            .arg("--state-dir")
            .arg(&fixture.state)
            .args(words)
            .current_dir(fixture.root.path())
            .output()?
            .status
            .success())
    };
    assert!(run(&["backup", "copy"])?);
    assert!(copy.is_file());
    assert!(!run(&["backup", "copy"])?);
    assert!(run(&["verify", "copy"])?);
    assert!(run(&["restore", "copy"])?);
    assert!(run(&["migrate"])?);
    assert!(!run(&["restore"])?);
    assert!(!run(&["migrate", "extra"])?);
    Ok(())
}

#[test]
fn upgrading_a_populated_v1_journal_preserves_the_old_database() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.send(1)?;
    Connection::open(fixture.journal())?
        .execute_batch("DROP TABLE provider_sessions; PRAGMA user_version=1;")?;
    let Migration::Upgraded { from, rollback } = migrate(&fixture.state)? else {
        anyhow::bail!("expected migration from schema 1");
    };
    assert_eq!(from, 1);
    assert_eq!(events(&fixture.journal())?, 1);
    assert_eq!(events(&rollback.join(JOURNAL_NAME))?, 1);
    let prior = Connection::open(rollback.join(JOURNAL_NAME))?;
    assert_eq!(
        prior.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?,
        1
    );
    assert_eq!(migrate(&fixture.state)?, Migration::AlreadyCurrent);
    Ok(())
}

#[test]
fn reject_missing_schema_before_publication_or_replacement() -> Result<()> {
    let fixture = Fixture::new()?;
    fs::write(fixture.journal(), "")?;
    let copy = fixture.path("empty-copy");
    assert!(backup(&fixture.state, &copy).is_err());
    assert!(!copy.exists());
    fixture.send(1)?;
    Connection::open(fixture.journal())?.execute_batch("DROP TABLE provider_sessions")?;
    assert!(migrate(&fixture.state).is_err());
    assert!(verify(&fixture.journal()).is_err());
    let destination = Fixture::new()?;
    destination.send(1)?;
    assert!(restore(&destination.state, &fixture.journal()).is_err());
    assert_eq!(events(&destination.journal())?, 1);
    Ok(())
}
