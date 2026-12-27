//! Read-only queries through the host's GitHub CLI.
//!
//! Only `list`, `view` and `checks` subcommands are ever run. Authentication
//! stays with `gh`.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{Repository, Result, process};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Actor {
    pub login: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Label {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(deserialize = "camelCase"))]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub url: String,
    pub author: Option<Actor>,
    pub labels: Vec<Label>,
    pub updated_at: String,
    /// Present only when viewing one issue.
    #[serde(default)]
    pub body: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(deserialize = "camelCase"))]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub url: String,
    pub author: Option<Actor>,
    pub head_ref_name: String,
    pub base_ref_name: String,
    pub is_draft: bool,
    pub review_decision: Option<String>,
    pub updated_at: String,
    /// Present only when viewing one pull request.
    #[serde(default)]
    pub body: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all(deserialize = "camelCase"))]
pub struct Check {
    pub name: String,
    pub state: String,
    /// `pass`, `fail`, `pending`, `skipping` or `cancel`.
    pub bucket: String,
    pub link: String,
    pub workflow: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
}

const ISSUE_FIELDS: &str = "number,title,state,url,author,labels,updatedAt";
const PULL_FIELDS: &str =
    "number,title,state,url,author,headRefName,baseRefName,isDraft,reviewDecision,updatedAt";
const CHECK_FIELDS: &str = "name,state,bucket,link,workflow,startedAt,completedAt";

/// GitHub data for the repository that `gh` infers from a working tree.
#[derive(Clone, Debug)]
pub struct GitHub {
    directory: PathBuf,
    program: OsString,
    leading: Vec<OsString>,
}

impl GitHub {
    pub fn new(repository: &Repository) -> Self {
        Self::with_command(repository, "gh", Vec::new())
    }

    /// Uses another executable, with arguments placed before each query.
    pub fn with_command(
        repository: &Repository,
        program: impl Into<OsString>,
        leading: Vec<OsString>,
    ) -> Self {
        Self {
            directory: repository.root().to_path_buf(),
            program: program.into(),
            leading,
        }
    }

    /// Lists up to `limit` open issues.
    pub fn issues(&self, limit: u32) -> Result<Vec<Issue>> {
        let limit = limit.to_string();
        self.json(&["issue", "list", "--limit", &limit, "--json", ISSUE_FIELDS])
    }

    pub fn issue(&self, number: u64) -> Result<Issue> {
        let number = number.to_string();
        let fields = format!("{ISSUE_FIELDS},body");
        self.json(&["issue", "view", &number, "--json", &fields])
    }

    /// Lists up to `limit` open pull requests.
    pub fn pull_requests(&self, limit: u32) -> Result<Vec<PullRequest>> {
        let limit = limit.to_string();
        self.json(&["pr", "list", "--limit", &limit, "--json", PULL_FIELDS])
    }

    pub fn pull_request(&self, number: u64) -> Result<PullRequest> {
        let number = number.to_string();
        let fields = format!("{PULL_FIELDS},body");
        self.json(&["pr", "view", &number, "--json", &fields])
    }

    /// Checks of a pull request, including failing and pending ones.
    pub fn checks(&self, number: u64) -> Result<Vec<Check>> {
        let number = number.to_string();
        let output = process::run(
            "gh",
            &mut self.command(&["pr", "checks", &number, "--json", CHECK_FIELDS]),
        )?;
        match output.code {
            Some(0) => Ok(serde_json::from_slice(&output.stdout)?),
            // `gh` uses 1 for failing checks and 8 for pending ones.
            Some(1 | 8) if output.stdout.starts_with(b"[") => {
                Ok(serde_json::from_slice(&output.stdout)?)
            }
            Some(1)
                if String::from_utf8_lossy(&output.stderr).starts_with("no checks reported") =>
            {
                Ok(Vec::new())
            }
            _ => Err(output.into_error("gh")),
        }
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(&self.leading)
            .args(arguments)
            .current_dir(&self.directory)
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1");
        // These would point `gh` or `git` away from this working tree.
        for variable in ["GH_REPO", "GH_FORCE_TTY", "GIT_DIR", "GIT_WORK_TREE"] {
            command.env_remove(variable);
        }
        command
    }

    fn json<T: DeserializeOwned>(&self, arguments: &[&str]) -> Result<T> {
        let output = process::success("gh", &mut self.command(arguments))?;
        Ok(serde_json::from_slice(&output)?)
    }
}
