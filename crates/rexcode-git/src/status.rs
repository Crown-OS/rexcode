use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use serde::{Serialize, Serializer};

use crate::{Error, Repository, Result, Revision, process};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Unmerged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Tracked,
    Untracked,
    Conflicted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Entry {
    /// Relative to the root. Non UTF-8 bytes are replaced in JSON.
    #[serde(serialize_with = "lossy")]
    pub path: PathBuf,
    /// Source of a rename or copy.
    #[serde(serialize_with = "lossy_optional")]
    pub original_path: Option<PathBuf>,
    pub kind: EntryKind,
    /// Difference between HEAD and the index.
    pub staged: Option<Change>,
    /// Difference between the index and the working tree.
    pub unstaged: Option<Change>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Upstream {
    pub name: String,
    /// Absent when the upstream ref no longer exists.
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Status {
    pub revision: Revision,
    pub upstream: Option<Upstream>,
    pub entries: Vec<Entry>,
}

impl Status {
    pub fn staged(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|entry| entry.staged.is_some())
    }

    pub fn unstaged(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|entry| entry.unstaged.is_some())
    }

    pub fn untracked(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(|entry| entry.kind == EntryKind::Untracked)
    }
}

impl Repository {
    pub fn status(&self) -> Result<Status> {
        // Read first, so a concurrent change makes the revision stale.
        let revision = self.revision()?;
        let (upstream, entries) = self.read_status()?;
        Ok(Status {
            revision,
            upstream,
            entries,
        })
    }

    /// For display only. Avoids write-tree and the index lock needed to
    /// compute a revision for a subsequent mutation.
    pub fn entries(&self) -> Result<Vec<Entry>> {
        self.read_status().map(|(_, entries)| entries)
    }

    fn read_status(&self) -> Result<(Option<Upstream>, Vec<Entry>)> {
        let mut command = self.command();
        command.env("GIT_OPTIONAL_LOCKS", "0").args([
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--renames",
            "--untracked-files=all",
        ]);
        let output = process::success("git status", &mut command)?;
        parse(&output)
    }
}

fn parse(output: &[u8]) -> Result<(Option<Upstream>, Vec<Entry>)> {
    let mut upstream: Option<Upstream> = None;
    let mut entries = Vec::new();
    let mut records = output
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty());
    while let Some(record) = records.next() {
        if let Some(name) = record.strip_prefix(b"# branch.upstream ") {
            upstream = Some(Upstream {
                name: String::from_utf8_lossy(name).into_owned(),
                ahead: None,
                behind: None,
            });
        } else if let Some(counts) = record.strip_prefix(b"# branch.ab ") {
            if let Some(upstream) = upstream.as_mut() {
                let counts = String::from_utf8_lossy(counts);
                let mut counts = counts.split(' ');
                upstream.ahead = counts.next().and_then(|text| text.get(1..)?.parse().ok());
                upstream.behind = counts.next().and_then(|text| text.get(1..)?.parse().ok());
            }
        } else if record.starts_with(b"1 ") {
            entries.push(tracked(record, 9, EntryKind::Tracked)?);
        } else if record.starts_with(b"2 ") {
            let mut entry = tracked(record, 10, EntryKind::Tracked)?;
            let original = records.next().ok_or_else(|| malformed(record))?;
            entry.original_path = Some(path(original));
            entries.push(entry);
        } else if record.starts_with(b"u ") {
            let mut entry = tracked(record, 11, EntryKind::Conflicted)?;
            entry.staged = None;
            entry.unstaged = Some(Change::Unmerged);
            entries.push(entry);
        } else if let Some(name) = record.strip_prefix(b"? ") {
            entries.push(Entry {
                path: path(name),
                original_path: None,
                kind: EntryKind::Untracked,
                staged: None,
                unstaged: None,
            });
        }
    }
    Ok((upstream, entries))
}

/// Parses a porcelain v2 record whose path is the last of `count` fields.
fn tracked(record: &[u8], count: usize, kind: EntryKind) -> Result<Entry> {
    let fields: Vec<&[u8]> = record.splitn(count, |byte| *byte == b' ').collect();
    if fields.len() != count {
        return Err(malformed(record));
    }
    let [staged, unstaged] = fields[1] else {
        return Err(malformed(record));
    };
    Ok(Entry {
        path: path(fields[count - 1]),
        original_path: None,
        kind,
        staged: change(*staged),
        unstaged: change(*unstaged),
    })
}

fn change(code: u8) -> Option<Change> {
    match code {
        b'A' => Some(Change::Added),
        b'M' => Some(Change::Modified),
        b'D' => Some(Change::Deleted),
        b'R' => Some(Change::Renamed),
        b'C' => Some(Change::Copied),
        b'T' => Some(Change::TypeChanged),
        b'U' => Some(Change::Unmerged),
        _ => None,
    }
}

fn malformed(record: &[u8]) -> Error {
    Error::Parse(format!("status record {}", String::from_utf8_lossy(record)))
}

fn path(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsString::from_vec(bytes.to_vec()))
}

pub(crate) fn lossy<S: Serializer>(
    path: &Path,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_str(&path.to_string_lossy())
}

fn lossy_optional<S: Serializer>(
    path: &Option<PathBuf>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    match path {
        Some(path) => lossy(path, serializer),
        None => serializer.serialize_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_renames_conflicts_and_spaces() -> Result<()> {
        let output = b"# branch.upstream origin/main\0# branch.ab +2 -1\0\
2 R. N... 100644 100644 100644 aaaa aaaa R100 new name\0old name\0\
u UU N... 100644 100644 100644 100644 aaaa bbbb cccc both\0\
? loose file\0";
        let (upstream, entries) = parse(output)?;
        assert_eq!(
            upstream,
            Some(Upstream {
                name: "origin/main".into(),
                ahead: Some(2),
                behind: Some(1),
            })
        );
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].path, Path::new("new name"));
        assert_eq!(entries[0].original_path, Some("old name".into()));
        assert_eq!(entries[0].staged, Some(Change::Renamed));
        assert_eq!(entries[0].unstaged, None);
        assert_eq!(entries[1].kind, EntryKind::Conflicted);
        assert_eq!(entries[2].path, Path::new("loose file"));
        Ok(())
    }

    #[test]
    fn rejects_truncated_records() {
        assert!(parse(b"1 M. N...\0").is_err());
        assert!(parse(b"2 R. N... 1 1 1 a a R100 new\0").is_err());
    }
}
