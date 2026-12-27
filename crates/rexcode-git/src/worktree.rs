use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{Error, Repository, Result, process};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Worktree {
    #[serde(serialize_with = "crate::status::lossy")]
    pub path: PathBuf,
    pub head: Option<String>,
    /// Full ref name, absent when detached or bare.
    pub branch: Option<String>,
    pub bare: bool,
    pub locked: bool,
    pub prunable: bool,
}

/// What a new worktree checks out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeBranch {
    /// A local branch that no other worktree has checked out.
    Existing(String),
    /// A new branch starting at a commit.
    New { name: String, start: String },
}

impl Repository {
    pub fn worktrees(&self) -> Result<Vec<Worktree>> {
        let output = self.git(["worktree", "list", "--porcelain", "-z"])?;
        let mut worktrees: Vec<Worktree> = Vec::new();
        for line in output.split(|byte| *byte == 0) {
            if let Some(path) = line.strip_prefix(b"worktree ") {
                worktrees.push(Worktree {
                    path: PathBuf::from(OsString::from_vec(path.to_vec())),
                    ..Worktree::default()
                });
                continue;
            }
            let Some(worktree) = worktrees.last_mut() else {
                continue;
            };
            let text = String::from_utf8_lossy(line);
            let (key, value) = text.split_once(' ').unwrap_or((&text, ""));
            match key {
                "HEAD" => worktree.head = Some(value.to_string()),
                "branch" => worktree.branch = Some(value.to_string()),
                "bare" => worktree.bare = true,
                "locked" => worktree.locked = true,
                "prunable" => worktree.prunable = true,
                _ => {}
            }
        }
        Ok(worktrees)
    }

    /// Adds a worktree at an absolute path that is missing or an empty directory.
    pub fn create_worktree(&self, path: &Path, branch: &WorktreeBranch) -> Result<Repository> {
        if !path.is_absolute() {
            return Err(Error::RelativeWorktree(path.to_path_buf()));
        }
        let mut command = self.command();
        command.args(["worktree", "add"]);
        match branch {
            WorktreeBranch::Existing(name) => {
                self.check_branch_name(name)?;
                // Anything but a local branch would leave HEAD detached.
                self.resolve_commit(&format!("refs/heads/{name}"))?;
                command.arg("--").arg(path).arg(name);
            }
            WorktreeBranch::New { name, start } => {
                self.check_branch_name(name)?;
                let commit = self.resolve_commit(start)?;
                command
                    .args(["--no-track", "-b", name, "--"])
                    .arg(path)
                    .arg(commit);
            }
        }
        process::success("git worktree add", &mut command)?;
        Repository::open(path)
    }
}
