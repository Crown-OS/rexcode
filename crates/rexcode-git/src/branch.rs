use serde::Serialize;

use crate::{Error, Repository, Result, process};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Branch {
    /// Full ref name, under `refs/heads/` or `refs/remotes/`.
    pub reference: String,
    pub commit: String,
    /// Checked out in this working tree.
    pub current: bool,
    pub upstream: Option<String>,
    /// Working tree that has this branch checked out.
    pub worktree: Option<String>,
}

impl Repository {
    /// Lists local and remote tracking branches without contacting remotes.
    pub fn branches(&self) -> Result<Vec<Branch>> {
        let output = self.git([
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(HEAD)%00%(upstream)%00%(worktreepath)%00",
            "refs/heads",
            "refs/remotes",
        ])?;
        let text = String::from_utf8_lossy(&output);
        let fields: Vec<&str> = text.split('\0').collect();
        Ok(fields
            .as_chunks::<5>()
            .0
            .iter()
            .map(|record| Branch {
                reference: record[0].trim_start_matches('\n').to_string(),
                commit: record[1].to_string(),
                current: record[2] == "*",
                upstream: (!record[3].is_empty()).then(|| record[3].to_string()),
                worktree: (!record[4].is_empty()).then(|| record[4].to_string()),
            })
            .collect())
    }

    /// Creates a branch at `start` without checking it out.
    pub fn create_branch(&self, name: &str, start: &str) -> Result<()> {
        self.check_branch_name(name)?;
        let commit = self.resolve_commit(start)?;
        self.git(["branch", "--no-track", "--", name, commit.as_str()])?;
        Ok(())
    }

    pub(crate) fn check_branch_name(&self, name: &str) -> Result<()> {
        let invalid = || Error::InvalidBranch(name.to_string());
        if name.is_empty() || name.starts_with('-') {
            return Err(invalid());
        }
        let mut command = self.command();
        command.args(["check-ref-format", "--branch", name]);
        let output = process::run("git check-ref-format", &mut command)?;
        // Shorthand such as `@{-1}` expands to a different name.
        if output.code != Some(0) || process::line(output.stdout)? != name {
            return Err(invalid());
        }
        Ok(())
    }

    pub(crate) fn resolve_commit(&self, revision: &str) -> Result<String> {
        let spec = format!("{revision}^{{commit}}");
        self.query([
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            spec.as_str(),
        ])?
        .ok_or_else(|| Error::UnknownCommit(revision.to_string()))
    }
}
