//! IDs of the chats this desktop knows about. The protocol cannot list them.
//! Titles and messages are always read from the daemon.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use rexcode_protocol::ConversationId;

#[derive(Debug)]
pub struct Index {
    path: PathBuf,
}

impl Index {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// A missing file is an empty index. A damaged one is an error.
    pub fn load(&self) -> anyhow::Result<Vec<ConversationId>> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error).context("cannot read the chat list"),
        };
        serde_json::from_slice(&bytes)
            .with_context(|| format!("invalid chat list {}", self.path.display()))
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
        let parent = self.path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(parent).context("cannot create the state directory")?;
        let lock = fs::File::options()
            .create(true)
            .append(true)
            .open(self.path.with_extension("lock"))?;
        lock.lock()?;
        let mut ids = self.load()?;
        ids.retain(|id| Some(*id) != removed);
        let mut known: std::collections::BTreeSet<_> = ids.iter().copied().collect();
        ids.extend(additions.iter().copied().filter(|id| known.insert(*id)));
        let temporary = self.path.with_extension("tmp");
        let mut file = fs::File::create(&temporary).context("cannot write the chat list")?;
        file.write_all(&serde_json::to_vec(&ids)?)?;
        file.sync_all()?;
        fs::rename(&temporary, &self.path).context("cannot replace the chat list")?;
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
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
