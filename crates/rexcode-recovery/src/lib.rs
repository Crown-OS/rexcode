//! Backup, restore and schema upgrade of the daemon's journal.
//!
//! - [`backup`] is safe while the daemon runs. It publishes a self-contained
//!   file only after verifying a copy of it, and never overwrites anything.
//! - [`restore`] and [`migrate`] require the daemon to be stopped. Each builds
//!   and verifies the new journal beside the live one, preserves the live files
//!   in a rollback directory and then renames the new journal into place.
//!
//! Restoring an older backup forgets the commands accepted after it, so a
//! client that sends one of them again will have it run again.

use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use rexcode_protocol::{ConversationId, ConversationState, Sequence};
use rexcode_store::Store;
use rusqlite::{Connection, OpenFlags};
use tempfile::TempDir;

/// The names `rexcoded` uses inside its state directory.
pub const JOURNAL_NAME: &str = "journal.sqlite3";
const LOCK_NAME: &str = "daemon.lock";

/// The schema that [`Store::open`] produces.
pub use rexcode_store::SCHEMA_VERSION;

/// Files SQLite may keep beside a database and would apply to its replacement.
const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

#[derive(Debug, PartialEq, Eq)]
pub enum Migration {
    AlreadyCurrent,
    Upgraded {
        from: i64,
        /// Holds the journal as it was before the upgrade.
        rollback: PathBuf,
    },
}

/// Writes a verified copy of the journal to `destination`, which must not exist.
pub fn backup(state_dir: &Path, destination: &Path) -> Result<()> {
    let name = destination
        .file_name()
        .context("the backup destination must name a file")?;
    let parent = match destination.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let parent = parent
        .canonicalize()
        .with_context(|| format!("cannot use directory {}", parent.display()))?;
    let destination = parent.join(name);
    // A leftover journal would be applied to the new backup when it is read.
    for path in std::iter::once(destination.clone()).chain(sidecars(&destination)) {
        ensure!(!exists(&path)?, "{} already exists", path.display());
    }

    let staging = staging_in(&parent)?;
    let staged = staging.path().join("backup");
    snapshot(&state_dir.join(JOURNAL_NAME), &staged)?;
    require_store(&staged)?;
    // Verification opens the store, which may rewrite it, so check a copy.
    let scratch = staging.path().join("scratch");
    fs::copy(&staged, &scratch)?;
    check(&scratch)?;

    sync(&staged)?;
    // Unlike a rename, linking fails rather than replace an existing file.
    fs::hard_link(&staged, &destination)
        .with_context(|| format!("cannot publish {}", destination.display()))?;
    sync(&parent)
}

/// Checks that `backup` could be restored, without touching the journal.
pub fn verify(backup: &Path) -> Result<()> {
    let staging = staging_in(&std::env::temp_dir())?;
    let scratch = staging.path().join("scratch");
    snapshot(backup, &scratch)?;
    require_store(&scratch)?;
    check(&scratch)
}

/// Replaces the journal with `backup`, upgrading an older schema.
///
/// Returns the directory that preserves the previous journal, if there was one.
pub fn restore(state_dir: &Path, backup: &Path) -> Result<Option<PathBuf>> {
    let _lock = lock(state_dir)?;
    let staging = staging_in(state_dir)?;
    let staged = staging.path().join(JOURNAL_NAME);
    snapshot(backup, &staged)?;
    // An empty database is a valid SQLite file but must not erase a journal.
    require_store(&staged)?;
    check(&staged)?;
    install(state_dir, &staged)
}

/// Upgrades the journal to [`SCHEMA_VERSION`], keeping the original.
pub fn migrate(state_dir: &Path) -> Result<Migration> {
    let _lock = lock(state_dir)?;
    let live = state_dir.join(JOURNAL_NAME);
    let from = schema_version(&open_read_only(&live)?)?;
    if from == SCHEMA_VERSION {
        return Ok(Migration::AlreadyCurrent);
    }
    let staging = staging_in(state_dir)?;
    let staged = staging.path().join(JOURNAL_NAME);
    snapshot(&live, &staged)?;
    check(&staged)?;
    let rollback = install(state_dir, &staged)?.context("the journal disappeared")?;
    Ok(Migration::Upgraded { from, rollback })
}

/// Excludes the daemon for as long as the returned file lives.
fn lock(state_dir: &Path) -> Result<File> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(state_dir)
        .with_context(|| format!("cannot use directory {}", state_dir.display()))?;
    ensure!(
        fs::symlink_metadata(state_dir)?.is_dir(),
        "{} is not a real directory",
        state_dir.display()
    );
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(state_dir.join(LOCK_NAME))
        .context("cannot open the lock file")?;
    file.try_lock()
        .context("cannot lock the state directory; stop rexcoded first")?;
    Ok(file)
}

fn staging_in(directory: &Path) -> Result<TempDir> {
    tempfile::Builder::new()
        .prefix(".recovery-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(directory)
        .with_context(|| format!("cannot write to {}", directory.display()))
}

fn open_read_only(path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(path, flags)
        .with_context(|| format!("cannot open {}", path.display()))
}

/// Copies one consistent view of `source`, including its write-ahead log.
fn snapshot(source: &Path, into: &Path) -> Result<()> {
    let target = into.to_str().context("the path is not valid UTF-8")?;
    open_read_only(source)?
        .execute("VACUUM INTO ?1", [target])
        .with_context(|| format!("cannot copy {}", source.display()))?;
    fs::set_permissions(into, Permissions::from_mode(0o600))?;
    Ok(())
}

/// Rejects newer schemas and databases that are neither a store nor empty.
fn schema_version(connection: &Connection) -> Result<i64> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    ensure!(
        (0..=SCHEMA_VERSION).contains(&version),
        "unsupported store schema {version}; this build supports {SCHEMA_VERSION}"
    );
    if version == 0 {
        let objects: i64 =
            connection.query_row("SELECT COUNT(*) FROM sqlite_schema", [], |row| row.get(0))?;
        ensure!(objects == 0, "the database is not a Rexcode store");
    }
    if version >= 1 {
        for sql in [
            "SELECT conversation_id,snapshot FROM snapshots LIMIT 0",
            "SELECT conversation_id,sequence,envelope FROM events LIMIT 0",
            "SELECT command_id,conversation_id,sequence,pending FROM commands LIMIT 0",
        ] {
            connection
                .prepare(sql)
                .context("incomplete journal schema")?;
        }
    }
    if version >= 2 {
        connection
            .prepare("SELECT conversation_id,provider,session_id FROM provider_sessions LIMIT 0")?;
    }
    if version >= 3 {
        connection.prepare("SELECT cwd FROM provider_sessions LIMIT 0")?;
    }
    Ok(version)
}

fn require_store(path: &Path) -> Result<()> {
    ensure!(
        schema_version(&open_read_only(path)?)? > 0,
        "the backup is empty, not a Rexcode store"
    );
    Ok(())
}

/// Migrates a private copy in place and replays every conversation in it.
fn check(path: &Path) -> Result<()> {
    let connection = open_read_only(path)?;
    let integrity: String = connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(integrity == "ok", "integrity check failed: {integrity}");
    schema_version(&connection)?;
    drop(connection);

    let store = Store::open(path)?;
    require_store(path)?;
    for conversation in conversations(path)? {
        let replay = store.replay(conversation, Sequence::START)?;
        ConversationState::new(conversation)
            .resume(&replay)
            .with_context(|| format!("conversation {conversation} cannot be replayed"))?;
    }
    // Closing the last connection folds the write-ahead log into the file.
    drop(store);
    ensure!(
        !exists(&with_suffix(path, "-wal"))?,
        "the verified journal is not self-contained"
    );
    Ok(())
}

fn conversations(path: &Path) -> Result<Vec<ConversationId>> {
    let connection = open_read_only(path)?;
    let mut statement = connection.prepare(
        "SELECT conversation_id FROM events
         UNION SELECT conversation_id FROM snapshots
         UNION SELECT conversation_id FROM commands",
    )?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    rows.map(|row| Ok(row?.parse()?)).collect()
}

/// Moves a checked journal into place. The caller holds the lock.
fn install(state_dir: &Path, staged: &Path) -> Result<Option<PathBuf>> {
    let live = state_dir.join(JOURNAL_NAME);
    let mut present = Vec::new();
    for path in std::iter::once(live.clone()).chain(sidecars(&live)) {
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                ensure!(metadata.is_file(), "{} is not a file", path.display());
                present.push(path);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    sync(staged)?;
    let rollback = if present.is_empty() {
        None
    } else {
        Some(preserve(state_dir, &present)?)
    };

    // Fold the old log into the old file, so that the rename below is the only
    // step that changes what the daemon would read.
    if present.contains(&live) {
        checkpoint(&live)?;
    }
    // Anything left belongs to a missing or damaged journal, and is preserved.
    for path in sidecars(&live) {
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(error).with_context(|| format!("cannot remove {}", path.display()));
            }
            _ => {}
        }
    }
    sync(state_dir)?;
    fs::rename(staged, &live).context("cannot install the journal")?;
    sync(state_dir)?;
    Ok(rollback)
}

/// Copies the live files, exactly as they are, into a new directory.
fn preserve(state_dir: &Path, files: &[PathBuf]) -> Result<PathBuf> {
    let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let directory = state_dir.join(format!("rollback-{time}"));
    DirBuilder::new().mode(0o700).create(&directory)?;
    for file in files {
        let copy = directory.join(file.file_name().context("unnamed journal file")?);
        fs::copy(file, &copy).with_context(|| format!("cannot preserve {}", file.display()))?;
        fs::set_permissions(&copy, Permissions::from_mode(0o600))?;
        sync(&copy)?;
    }
    sync(&directory)?;
    sync(state_dir)?;
    Ok(directory)
}

/// Best effort for a damaged journal, but never ignores one that is in use.
fn checkpoint(path: &Path) -> Result<()> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let busy = Connection::open_with_flags(path, flags).and_then(|connection| {
        connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            row.get::<_, i64>(0)
        })
    });
    match busy {
        Ok(0) => Ok(()),
        Ok(_) => bail!("another process is using {}", path.display()),
        Err(error)
            if matches!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
            ) =>
        {
            Err(error).context("another process is using the journal")
        }
        Err(_) => Ok(()),
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn sidecars(path: &Path) -> impl Iterator<Item = PathBuf> {
    SIDECARS.iter().map(|suffix| with_suffix(path, suffix))
}

/// Unlike [`Path::exists`], counts dangling links and reports errors.
fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot inspect {}", path.display())),
    }
}

/// Makes a file's contents, or a directory's entries, durable.
fn sync(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|file| file.sync_all())
        .with_context(|| format!("cannot sync {}", path.display()))
}
