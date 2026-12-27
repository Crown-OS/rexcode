use std::path::PathBuf;

use crate::Revision;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not run {program}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{program} failed with status {status:?}: {stderr}")]
    Failed {
        program: String,
        /// `None` when the process was killed by a signal.
        status: Option<i32>,
        stderr: String,
    },
    #[error("unexpected output: {0}")]
    Parse(String),
    #[error("path must be relative and inside the working tree: {0:?}")]
    InvalidPath(PathBuf),
    #[error("not an untracked file: {0:?}")]
    NotUntracked(PathBuf),
    #[error("name at least one path")]
    NoPaths,
    #[error("invalid revision token")]
    InvalidRevisionToken,
    #[error("unknown commit: {0}")]
    UnknownCommit(String),
    #[error("invalid branch name: {0}")]
    InvalidBranch(String),
    #[error("repository changed: expected {expected}, found {actual}")]
    Stale {
        expected: Box<Revision>,
        actual: Box<Revision>,
    },
    #[error("commit message is empty")]
    EmptyMessage,
    #[error("nothing is staged")]
    NothingStaged,
    #[error("the index has unresolved conflicts")]
    Conflicted,
    #[error("finish or abort the {0} with git before committing here")]
    OperationInProgress(&'static str),
    #[error("a commit hook changed the index; review it again")]
    HookChangedIndex,
    #[error("a commit hook removed the sign-off")]
    MissingSignoff,
    #[error("worktree path must be absolute: {0:?}")]
    RelativeWorktree(PathBuf),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("invalid JSON from the GitHub CLI")]
    Json(#[from] serde_json::Error),
}
