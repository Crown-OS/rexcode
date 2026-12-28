use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use cap_fs_ext::DirExt;
use cap_std::ambient_authority;
use cap_std::fs::Dir;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat};
use serde::Serialize;

use crate::path::is_protected;
use crate::{Error, RelativePath, Result, Revision};

/// Largest file that can be read, searched or saved.
pub const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_LIST_ENTRIES: usize = 10_000;
const MAX_WALK_ENTRIES: usize = 50_000;
/// Dependency and build trees left out of search and watches.
const SKIPPED_DIRECTORIES: [&str; 2] = ["target", "node_modules"];
pub(crate) const TEMPORARY_PREFIX: &str = ".rexcode-save-";

/// An open project root.
#[derive(Debug)]
pub struct Workspace {
    root: Dir,
    path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub path: String,
    pub kind: EntryKind,
    pub size: u64,
}

#[derive(Debug, Serialize)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// Set when entries were left out because of the limit.
    pub truncated: bool,
    /// Names that are not UTF-8 and cannot be addressed.
    pub skipped: usize,
}

#[derive(Debug, Serialize)]
pub struct Document {
    pub path: String,
    pub revision: Revision,
    pub text: String,
}

pub(crate) struct Walked {
    pub path: RelativePath,
    pub kind: EntryKind,
    pub stat: Stat,
}

#[derive(Default)]
pub(crate) struct Walk {
    pub entries: Vec<Walked>,
    pub truncated: bool,
    pub skipped: usize,
}

impl Workspace {
    /// Opens a project root chosen by the user.
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let path = std::fs::canonicalize(root)?;
        let root = Dir::open_ambient_dir(&path, ambient_authority())?;
        Ok(Self { root, path })
    }

    /// The canonical root path, for display and approval records.
    pub fn root_path(&self) -> &Path {
        &self.path
    }

    /// Lists one directory, sorted by path.
    pub fn list(&self, path: &str) -> Result<Listing> {
        let path = RelativePath::parse(path)?;
        let directory = self.directory(path.components())?;
        let mut listing = Listing {
            entries: Vec::new(),
            truncated: false,
            skipped: 0,
        };
        for entry in directory.entries()? {
            let Ok(name) = entry?.file_name().into_string() else {
                listing.skipped += 1;
                continue;
            };
            if is_protected(&name) {
                continue;
            }
            if listing.entries.len() == MAX_LIST_ENTRIES {
                listing.truncated = true;
                break;
            }
            // An entry can disappear while the directory is being read.
            let Some(stat) = stat(&directory, &name)? else {
                continue;
            };
            listing.entries.push(Entry {
                path: path.child(&name).to_string(),
                kind: kind(&stat),
                size: u64::try_from(stat.st_size).unwrap_or(0),
            });
        }
        listing.entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(listing)
    }

    /// Reads a text file along with the revision needed to save it.
    pub fn read(&self, path: &str) -> Result<Document> {
        let path = RelativePath::parse(path)?;
        let bytes = self.bytes(&path)?;
        let revision = Revision::of(&bytes);
        let text = String::from_utf8(bytes).map_err(|_| Error::NotText(path.to_string()))?;
        Ok(Document {
            path: path.to_string(),
            revision,
            text,
        })
    }

    /// Read a bounded regular file via the workspace directory without following links.
    pub fn bytes(&self, path: &RelativePath) -> Result<Vec<u8>> {
        let (parents, name) = path.split()?;
        let directory = self.directory(parents)?;
        read_file(&directory, name, &path.to_string())
    }

    /// Opens a directory one component at a time without following links.
    pub(crate) fn directory(&self, components: &[String]) -> Result<Dir> {
        let mut directory = self.root.try_clone()?;
        for (index, name) in components.iter().enumerate() {
            if stat(&directory, name)?.is_some_and(|s| kind(&s) == EntryKind::Symlink) {
                return Err(Error::Symlink(components[..=index].join("/")));
            }
            directory = directory.open_dir_nofollow(name)?;
        }
        Ok(directory)
    }

    /// Visits everything below `start`, without following links.
    pub(crate) fn walk(&self, start: &RelativePath) -> Result<Walk> {
        let mut walk = Walk::default();
        let mut pending = vec![start.clone()];
        while let Some(parent) = pending.pop() {
            let opened = self
                .directory(parent.components())
                .and_then(|directory| Ok((directory.entries()?, directory)));
            let (entries, directory) = match opened {
                Ok(opened) => opened,
                Err(error) if parent == *start => return Err(error),
                Err(_) => {
                    walk.skipped += 1;
                    continue;
                }
            };
            for entry in entries {
                let Ok(name) = entry?.file_name().into_string() else {
                    walk.skipped += 1;
                    continue;
                };
                if is_protected(&name) || name.starts_with(TEMPORARY_PREFIX) {
                    continue;
                }
                let Some(stat) = stat(&directory, &name)? else {
                    continue;
                };
                let kind = kind(&stat);
                if kind == EntryKind::Directory && SKIPPED_DIRECTORIES.contains(&name.as_str()) {
                    continue;
                }
                if walk.entries.len() == MAX_WALK_ENTRIES {
                    walk.truncated = true;
                    return Ok(walk);
                }
                let path = parent.child(&name);
                if kind == EntryKind::Directory {
                    pending.push(path.clone());
                }
                walk.entries.push(Walked { path, kind, stat });
            }
        }
        Ok(walk)
    }
}

/// Returns `None` when the name does not exist. Links are not followed.
pub(crate) fn stat(directory: &Dir, name: &str) -> Result<Option<Stat>> {
    match rustix::fs::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(stat)),
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn kind(stat: &Stat) -> EntryKind {
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::RegularFile => EntryKind::File,
        FileType::Directory => EntryKind::Directory,
        FileType::Symlink => EntryKind::Symlink,
        _ => EntryKind::Other,
    }
}

/// Reads a bounded regular file named directly inside `directory`.
pub(crate) fn read_file(directory: &Dir, name: &str, path: &str) -> Result<Vec<u8>> {
    match stat(directory, name)?.map(|s| kind(&s)) {
        Some(EntryKind::File) => {}
        Some(EntryKind::Symlink) => return Err(Error::Symlink(path.into())),
        Some(_) => return Err(Error::NotFile(path.into())),
        None => return Err(io::Error::from(io::ErrorKind::NotFound).into()),
    }
    // NONBLOCK keeps a FIFO swapped in after the check from stalling the open.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(rustix::fs::openat(directory, name, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(Error::NotFile(path.into()));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(Error::TooLarge(path.into()));
    }
    Ok(bytes)
}
