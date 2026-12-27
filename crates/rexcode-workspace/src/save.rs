use std::fmt;
use std::fs::File;
use std::io::{self, Write};
use std::str::FromStr;

use cap_std::fs::Dir;
use rustix::fs::{FlockOperation, Mode, OFlags, RenameFlags};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::files::{self, TEMPORARY_PREFIX};
use crate::{Error, MAX_FILE_BYTES, RelativePath, Result, Workspace};

/// SHA-256 of exact contents, in lowercase hexadecimal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Revision(String);

impl Revision {
    pub fn of(bytes: &[u8]) -> Self {
        Self(
            Sha256::digest(bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        )
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Revision {
    type Err = &'static str;

    fn from_str(text: &str) -> std::result::Result<Self, Self::Err> {
        let hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
        if text.len() == 64 && text.bytes().all(hex) {
            Ok(Self(text.into()))
        } else {
            Err("a revision is 64 lowercase hexadecimal digits")
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Saved {
    pub revision: Revision,
    /// False when the new contents are visible but the directory could not be
    /// synced, so they may not survive a power failure.
    pub durable: bool,
}

impl Workspace {
    /// Atomically replaces a file that is still at `expected`, or creates one
    /// when `expected` is `None`.
    ///
    /// Saves through this library are serialized with a directory lock. A
    /// program that ignores the lock can still write between the last revision
    /// check and the rename.
    pub fn save(&self, path: &str, text: &str, expected: Option<&Revision>) -> Result<Saved> {
        let path = RelativePath::parse(path)?;
        let (parents, name) = path.split()?;
        let shown = path.to_string();
        if text.len() > MAX_FILE_BYTES {
            return Err(Error::TooLarge(shown));
        }
        let directory = self.directory(parents)?;

        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let lock = File::from(rustix::fs::openat(&directory, ".", flags, Mode::empty())?);
        rustix::fs::flock(&lock, FlockOperation::LockExclusive)?;

        let mode = check(&directory, name, &shown, expected)?;
        let temporary = temporary_name()?;
        let result = replace(&directory, &temporary, name, &shown, text, expected, mode);
        if result.is_err() {
            // The original failure is more useful than a cleanup failure.
            let _ = directory.remove_file(&temporary);
        }
        result?;
        Ok(Saved {
            revision: Revision::of(text.as_bytes()),
            durable: lock.sync_all().is_ok(),
        })
    }
}

/// Verifies the expected revision and returns the existing permission bits.
fn check(
    directory: &Dir,
    name: &str,
    path: &str,
    expected: Option<&Revision>,
) -> Result<Option<u32>> {
    let Some(stat) = files::stat(directory, name)? else {
        return match expected {
            None => Ok(None),
            Some(_) => Err(Error::Conflict { current: None }),
        };
    };
    let current = Revision::of(&files::read_file(directory, name, path)?);
    if expected != Some(&current) {
        return Err(Error::Conflict {
            current: Some(current),
        });
    }
    // Renaming over a file would otherwise bypass its read-only mode.
    if stat.st_mode & 0o222 == 0 {
        return Err(Error::ReadOnly(path.into()));
    }
    Ok(Some(stat.st_mode & 0o777))
}

fn replace(
    directory: &Dir,
    temporary: &str,
    name: &str,
    path: &str,
    text: &str,
    expected: Option<&Revision>,
    mode: Option<u32>,
) -> Result<()> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    // New files follow the umask. Replacements stay private until chmod.
    let initial = Mode::from_raw_mode(if mode.is_some() { 0o600 } else { 0o666 });
    let mut file = File::from(rustix::fs::openat(directory, temporary, flags, initial)?);
    if let Some(mode) = mode {
        rustix::fs::fchmod(&file, Mode::from_raw_mode(mode))?;
    }
    file.write_all(text.as_bytes())?;
    file.sync_all()?;

    if check(directory, name, path, expected)? != mode {
        return Err(Error::Conflict {
            current: expected.cloned(),
        });
    }
    if expected.is_some() {
        directory.rename(temporary, directory, name)?;
        return Ok(());
    }
    match rustix::fs::renameat_with(
        directory,
        temporary,
        directory,
        name,
        RenameFlags::NOREPLACE,
    ) {
        Ok(()) => Ok(()),
        Err(rustix::io::Errno::EXIST) => {
            check(directory, name, path, None)?;
            Err(io::Error::from(io::ErrorKind::AlreadyExists).into())
        }
        Err(error) => Err(error.into()),
    }
}

fn temporary_name() -> Result<String> {
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(format!(
        "{TEMPORARY_PREFIX}{:032x}",
        u128::from_ne_bytes(random)
    ))
}
