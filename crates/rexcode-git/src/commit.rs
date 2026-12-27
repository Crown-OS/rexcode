//! Commits with a Developer Certificate of Origin sign-off.
//!
//! `git commit` would record whatever the index holds when it runs. This writes
//! the reviewed tree and moves the branch only if it still points at the
//! reviewed commit.

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{Error, Repository, Result, Revision, process};

const SIGNOFF: &str = "Signed-off-by: ";

impl Repository {
    /// Commits the index described by `expected` and returns the new commit ID.
    ///
    /// Commit hooks run. Merges, rebases, cherry picks and reverts in progress
    /// are refused.
    pub fn commit(&self, message: &str, expected: &Revision) -> Result<String> {
        let message = message.trim();
        if message.is_empty() {
            return Err(Error::EmptyMessage);
        }
        self.refuse_operation_in_progress()?;
        self.expect_revision(expected)?;
        let tree = expected.index_tree.as_deref().ok_or(Error::Conflicted)?;
        let unchanged = match &expected.head {
            Some(head) => {
                let spec = format!("{head}^{{tree}}");
                process::line(self.git(["rev-parse", "--verify", spec.as_str()])?)? == tree
            }
            None => self.git(["ls-files", "-z"])?.is_empty(),
        };
        if unchanged {
            return Err(Error::NothingStaged);
        }

        let identity = process::line(self.git(["var", "GIT_COMMITTER_IDENT"])?)?;
        let end = identity
            .rfind('>')
            .ok_or_else(|| Error::Parse("committer identity".into()))?;
        let signoff = format!("{SIGNOFF}{}", &identity[..=end]);

        let file = MessageFile::create(&self.git_dir, message)?;
        let path = file.0.as_os_str();
        self.git([
            OsStr::new("interpret-trailers"),
            OsStr::new("--in-place"),
            OsStr::new("--no-divider"),
            OsStr::new("--if-exists"),
            OsStr::new("addIfDifferent"),
            OsStr::new("--trailer"),
            OsStr::new(&signoff),
            path,
        ])?;

        self.hook("pre-commit", &[])?;
        self.hook("prepare-commit-msg", &[path, OsStr::new("message")])?;
        self.hook("commit-msg", &[path])?;
        if self.revision()?.index_tree.as_deref() != Some(tree) {
            return Err(Error::HookChangedIndex);
        }

        let message = clean(&process::text(fs::read(&file.0)?)?);
        if !message.lines().any(|line| line == signoff) {
            return Err(Error::MissingSignoff);
        }
        let subject = message
            .lines()
            .find(|line| !line.is_empty() && !line.starts_with(SIGNOFF))
            .ok_or(Error::EmptyMessage)?;
        fs::write(&file.0, &message)?;

        let mut command = self.command();
        command.arg("commit-tree");
        if self
            .query(["config", "--type=bool", "--get", "commit.gpgsign"])?
            .as_deref()
            == Some("true")
        {
            command.arg("--gpg-sign");
        }
        command.arg(tree);
        if let Some(head) = &expected.head {
            command.args(["-p", head]);
        }
        command.arg("-F").arg(path);
        let commit = process::line(process::success("git commit-tree", &mut command)?)?;
        self.refuse_operation_in_progress()?;
        self.expect_revision(expected)?;

        // An empty old value requires that the ref does not exist yet.
        let old = expected.head.as_deref().unwrap_or_default();
        let reflog = format!("commit: {subject}");
        let mut command = self.command();
        command.args(["update-ref", "-m", &reflog]);
        match &expected.branch {
            Some(branch) => command.arg(branch),
            None => command.args(["--no-deref", "HEAD"]),
        };
        command.args([commit.as_str(), old]);
        process::success("git update-ref", &mut command)?;

        // As with `git commit`, this hook cannot undo the commit.
        let _ = self.hook("post-commit", &[]);
        Ok(commit)
    }

    fn hook(&self, name: &str, arguments: &[&OsStr]) -> Result<()> {
        let mut command = self.command();
        command
            .env("GIT_EDITOR", ":")
            .args(["hook", "run", "--ignore-missing", name, "--"])
            .args(arguments);
        process::success(&format!("{name} hook"), &mut command)?;
        Ok(())
    }

    fn refuse_operation_in_progress(&self) -> Result<()> {
        for (marker, operation) in [
            ("MERGE_HEAD", "merge"),
            ("CHERRY_PICK_HEAD", "cherry-pick"),
            ("REVERT_HEAD", "revert"),
            ("rebase-merge", "rebase"),
            ("rebase-apply", "rebase"),
        ] {
            if self.git_dir.join(marker).try_exists()? {
                return Err(Error::OperationInProgress(operation));
            }
        }
        Ok(())
    }
}

/// Strips trailing whitespace and surrounding blank lines.
fn clean(message: &str) -> String {
    let lines: Vec<&str> = message.lines().map(str::trim_end).collect();
    let mut cleaned = lines.join("\n").trim_matches('\n').to_string();
    cleaned.push('\n');
    cleaned
}

/// A private message file that is removed when dropped.
struct MessageFile(PathBuf);

impl MessageFile {
    fn create(directory: &Path, message: &str) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "rexcode-commit-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = directory.join(name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let guard = Self(path);
        writeln!(file, "{message}")?;
        Ok(guard)
    }
}

impl Drop for MessageFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
