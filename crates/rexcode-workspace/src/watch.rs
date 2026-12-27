use std::collections::BTreeMap;
use std::io;

use rustix::fs::Stat;
use serde::Serialize;

use crate::{EntryKind, Error, RelativePath, Result, Workspace};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Created,
    Modified,
    Removed,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    pub path: String,
    pub kind: ChangeKind,
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    kind: EntryKind,
    inode: i128,
    size: i128,
    modified: (i128, i128),
    changed: (i128, i128),
}

impl Stamp {
    fn new(kind: EntryKind, stat: &Stat) -> Self {
        // Directory times change with their children, which are reported.
        let file = kind != EntryKind::Directory;
        let when = |value: i128| if file { value } else { 0 };
        Self {
            kind,
            inode: stat.st_ino as i128,
            size: when(stat.st_size as i128),
            modified: (
                when(stat.st_mtime as i128),
                when(stat.st_mtime_nsec as i128),
            ),
            changed: (
                when(stat.st_ctime as i128),
                when(stat.st_ctime_nsec as i128),
            ),
        }
    }
}

/// Polls a directory tree for changes.
///
/// Polling keeps all access inside the project handle. Several changes between
/// polls are reported as their net effect.
#[derive(Debug)]
pub struct Watcher<'a> {
    workspace: &'a Workspace,
    scope: RelativePath,
    seen: BTreeMap<String, Stamp>,
}

impl Workspace {
    pub fn watch(&self, path: &str) -> Result<Watcher<'_>> {
        let scope = RelativePath::parse(path)?;
        self.directory(scope.components())?;
        let seen = snapshot(self, &scope)?;
        Ok(Watcher {
            workspace: self,
            scope,
            seen,
        })
    }
}

impl Watcher<'_> {
    /// Returns changes since the previous successful poll, sorted by path.
    pub fn poll(&mut self) -> Result<Vec<Change>> {
        let next = snapshot(self.workspace, &self.scope)?;
        let mut changes = Vec::new();
        for (path, stamp) in &next {
            let kind = match self.seen.get(path) {
                None => ChangeKind::Created,
                Some(previous) if previous != stamp => ChangeKind::Modified,
                Some(_) => continue,
            };
            changes.push(Change {
                path: path.clone(),
                kind,
            });
        }
        for path in self.seen.keys().filter(|path| !next.contains_key(*path)) {
            changes.push(Change {
                path: path.clone(),
                kind: ChangeKind::Removed,
            });
        }
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        self.seen = next;
        Ok(changes)
    }
}

fn snapshot(workspace: &Workspace, scope: &RelativePath) -> Result<BTreeMap<String, Stamp>> {
    let walk = match workspace.walk(scope) {
        Ok(walk) => walk,
        // A removed scope is an empty one.
        Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(BTreeMap::new());
        }
        Err(error) => return Err(error),
    };
    // A partial snapshot would report false removals.
    if walk.truncated {
        return Err(Error::TooLarge(scope.to_string()));
    }
    Ok(walk
        .entries
        .into_iter()
        .map(|entry| {
            let stamp = Stamp::new(entry.kind, &entry.stat);
            (entry.path.to_string(), stamp)
        })
        .collect())
}
