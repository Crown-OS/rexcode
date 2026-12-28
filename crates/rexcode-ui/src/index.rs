//! IDs of the chats this desktop knows about. The protocol cannot list them.
//! Titles and messages are always read from the daemon.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use rexcode_protocol::ConversationId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug)]
pub struct Index {
    path: PathBuf,
}

/// The open chat tabs in order, the selected chat and the panes beside it, kept
/// across restarts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Session {
    pub tabs: Vec<ConversationId>,
    pub active: Option<ConversationId>,
    /// The side panes in the order shown. Absent from older files.
    #[serde(default)]
    pub beside: Vec<ConversationId>,
    /// Whether Chats was showing, so the next launch opens there. Absent from
    /// older files, which open on the Dashboard.
    #[serde(default)]
    pub on_chats: bool,
}

impl Index {
    /// `None` if no session was ever saved.
    pub(crate) fn load_session(&self) -> anyhow::Result<Option<Session>> {
        let bytes = match fs::read(self.path.with_extension("tabs")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("cannot read the chat tabs"),
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .context("invalid chat tabs")
    }

    /// The last window to save wins.
    pub(crate) fn save_session(&self, session: &Session) -> anyhow::Result<()> {
        let _lock = self.lock()?;
        self.replace(&self.path.with_extension("tabs"), "tabs.tmp", session)
    }

    /// A file beside the chat list. A missing one is empty.
    pub(crate) fn load_sidecar<T: Default + serde::de::DeserializeOwned>(
        &self,
        extension: &str,
    ) -> anyhow::Result<T> {
        self.read_bounded(extension, u64::MAX)
    }

    pub(crate) fn read_bounded<T: Default + serde::de::DeserializeOwned>(
        &self,
        extension: &str,
        limit: u64,
    ) -> anyhow::Result<T> {
        use std::io::Read;
        let read = |mut file: fs::File| -> io::Result<Vec<u8>> {
            if !file.metadata()?.is_file() {
                return Err(io::Error::other("expected a regular file"));
            }
            let mut bytes = Vec::new();
            Read::by_ref(&mut file)
                .take(limit.saturating_add(1))
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > limit {
                return Err(io::Error::other("sidecar exceeds size limit"));
            }
            Ok(bytes)
        };
        match fs::File::open(self.path.with_extension(extension)).and_then(read) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("invalid sidecar file"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
            Err(error) => Err(error).context("cannot read a sidecar file"),
        }
    }

    /// Changes a sidecar under the lock. A damaged one is not overwritten.
    pub(crate) fn update_sidecar<T: Default + Serialize + serde::de::DeserializeOwned>(
        &self,
        extension: &str,
        change: impl FnOnce(&mut T),
    ) -> anyhow::Result<()> {
        let _lock = self.lock()?;
        let mut contents = self.load_sidecar(extension)?;
        change(&mut contents);
        let temporary = format!("{extension}.tmp");
        self.replace(&self.path.with_extension(extension), &temporary, &contents)
    }

    /// [`Self::update_sidecar`] for contents only the owner may read.
    pub(crate) fn update_private_sidecar<T>(
        &self,
        extension: &str,
        change: impl FnOnce(&mut T),
    ) -> anyhow::Result<()>
    where
        T: Default + Serialize + serde::de::DeserializeOwned,
    {
        self.edit_private(extension, u64::MAX, |contents| {
            change(contents);
            Ok(())
        })
        .map(drop)
    }

    /// Validate the edit under the lock before creating a replacement file.
    pub(crate) fn edit_private<T, R>(
        &self,
        extension: &str,
        limit: u64,
        edit: impl FnOnce(&mut T) -> anyhow::Result<R>,
    ) -> anyhow::Result<(T, R)>
    where
        T: Default + Serialize + serde::de::DeserializeOwned,
    {
        use std::os::unix::fs::OpenOptionsExt;
        let _lock = self.lock()?;
        let mut contents = self.read_bounded(extension, limit)?;
        let result = edit(&mut contents)?;
        let temporary = self.path.with_extension(format!("{extension}.tmp"));
        // A leftover would keep its old permissions.
        match fs::remove_file(&temporary) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        let mut file = fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&serde_json::to_vec(&contents)?)?;
        file.sync_all()?;
        fs::rename(&temporary, self.path.with_extension(extension))?;
        fs::File::open(self.parent())?.sync_all()?;
        Ok((contents, result))
    }

    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// A missing file is an empty index. A damaged one is an error.
    pub fn load(&self) -> anyhow::Result<Vec<ConversationId>> {
        read_ids(&self.path, "chat list")
    }

    /// Chats hidden from the sidebar. Kept beside the chat list, so archiving
    /// only ever changes what this desktop shows.
    pub fn load_archived(&self) -> anyhow::Result<Vec<ConversationId>> {
        read_ids(&self.path.with_extension("archive"), "chat archive")
    }

    /// Archives or restores one chat, keeping changes made by other windows.
    pub fn set_archived(&self, id: ConversationId, archived: bool) -> anyhow::Result<()> {
        let _lock = self.lock()?;
        let mut ids = self.load_archived()?;
        ids.retain(|other| *other != id);
        if archived {
            ids.push(id);
        }
        self.replace(&self.path.with_extension("archive"), "archive.tmp", &ids)
    }

    /// Merge additions under a stable sidecar lock across atomic renames.
    pub fn save(&self, ids: &[ConversationId]) -> anyhow::Result<()> {
        self.update(ids, None)
    }

    pub(crate) fn remove(&self, id: ConversationId) -> anyhow::Result<()> {
        self.update(&[], Some(id))
    }

    fn update(
        &self,
        additions: &[ConversationId],
        removed: Option<ConversationId>,
    ) -> anyhow::Result<()> {
        let _lock = self.lock()?;
        let mut ids = self.load()?;
        ids.retain(|id| Some(*id) != removed);
        let mut known: std::collections::BTreeSet<_> = ids.iter().copied().collect();
        ids.extend(additions.iter().copied().filter(|id| known.insert(*id)));
        self.replace(&self.path, "tmp", &ids)
    }

    fn parent(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    /// Held until the returned file is dropped.
    fn lock(&self) -> anyhow::Result<fs::File> {
        fs::create_dir_all(self.parent()).context("cannot create the state directory")?;
        let lock = fs::File::options()
            .create(true)
            .append(true)
            .open(self.path.with_extension("lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    /// Atomically replaces `target`, a file beside the chat list, by way of the
    /// sibling with the `temporary` extension. The lock must be held.
    fn replace(
        &self,
        target: &Path,
        temporary: &str,
        contents: &(impl Serialize + ?Sized),
    ) -> anyhow::Result<()> {
        let temporary = self.path.with_extension(temporary);
        let mut file = fs::File::create(&temporary).context("cannot write the chat list")?;
        file.write_all(&serde_json::to_vec(contents)?)?;
        file.sync_all()?;
        fs::rename(&temporary, target).context("cannot replace the chat list")?;
        fs::File::open(self.parent())?.sync_all()?;
        Ok(())
    }
}

fn read_ids(path: &Path, what: &str) -> anyhow::Result<Vec<ConversationId>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("cannot read the {what}")),
    };
    serde_json::from_slice(&bytes).with_context(|| format!("invalid {what} {}", path.display()))
}

impl Index {
    /// A transfer is shared by windows, and survives a crash before insertion.
    pub(crate) fn transfer(&self) -> anyhow::Result<Option<String>> {
        match fs::read_to_string(self.path.with_extension("transfer")) {
            Ok(text) => Ok(Some(text)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    pub(crate) fn change_transfer(
        &self,
        old: Option<&str>,
        new: Option<&str>,
    ) -> anyhow::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let parent = self.path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let lock = fs::File::options()
            .create(true)
            .append(true)
            .open(self.path.with_extension("lock"))?;
        lock.lock()?;
        anyhow::ensure!(
            self.transfer()?.as_deref() == old,
            "Draft transfer changed in another window"
        );
        let dest = self.path.with_extension("transfer");
        if let Some(text) = new {
            let tmp = self.path.with_extension("transfer.tmp");
            let mut file = fs::File::options()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::rename(tmp, dest)?;
        } else if old.is_some() {
            fs::remove_file(dest)?;
        }
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
}
