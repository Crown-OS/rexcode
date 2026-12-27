//! Git working tree operations for Linux, plus read-only GitHub queries.
//!
//! Git and the GitHub CLI are run as child processes without a shell. Nothing
//! here pushes, fetches or writes to GitHub.
//!
//! Repository hooks and content filters configured by the user still run, so
//! only open repositories whose configuration is trusted.

mod branch;
mod commit;
mod diff;
mod error;
mod github;
mod index;
mod process;
mod revision;
mod status;
mod worktree;

use std::ffi::OsStr;
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

pub use branch::Branch;
pub use diff::DiffKind;
pub use error::{Error, Result};
pub use github::{Actor, Check, GitHub, Issue, Label, PullRequest};
pub use revision::Revision;
pub use status::{Change, Entry, EntryKind, Status, Upstream};
pub use worktree::{Worktree, WorktreeBranch};

/// A non-bare Git working tree.
#[derive(Clone, Debug)]
pub struct Repository {
    root: PathBuf,
    git_dir: PathBuf,
}

impl Repository {
    /// Opens the working tree that contains `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let locate = |query: &str| -> Result<PathBuf> {
            let mut command = git_command(path);
            command.args(["rev-parse", query]);
            let mut bytes = process::success("git rev-parse", &mut command)?;
            if bytes.last() == Some(&b'\n') {
                bytes.pop();
            }
            Ok(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
        };
        Ok(Self {
            root: locate("--show-toplevel")?,
            git_dir: locate("--absolute-git-dir")?,
        })
    }

    /// The top directory of the working tree. File paths are relative to it.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn command(&self) -> Command {
        git_command(&self.root)
    }

    /// Runs a command that must succeed and returns its standard output.
    fn git<I, S>(&self, arguments: I) -> Result<Vec<u8>>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = self.command();
        command.args(arguments);
        process::success("git", &mut command)
    }

    /// Runs a query that exits with status 1 when there is no answer.
    fn query<I, S>(&self, arguments: I) -> Result<Option<String>>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = self.command();
        command.args(arguments);
        let output = process::run("git", &mut command)?;
        match output.code {
            Some(0) => Ok(Some(process::line(output.stdout)?)),
            Some(1) => Ok(None),
            _ => Err(output.into_error("git")),
        }
    }
}

fn git_command(directory: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(directory)
        .args(["-c", "core.fsmonitor=false"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    // Inherited values would redirect commands away from `directory`.
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_PREFIX",
        "GIT_EXTERNAL_DIFF",
        "GIT_DIFF_OPTS",
    ] {
        command.env_remove(variable);
    }
    command
}

/// Rejects paths that are empty, absolute or climb out of the working tree.
fn check_path(path: &Path) -> Result<()> {
    let contained = path
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if path.as_os_str().is_empty() || !contained {
        return Err(Error::InvalidPath(path.to_path_buf()));
    }
    Ok(())
}
