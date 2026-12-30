//! Read-only import of user-supplied issue snapshots.
//!
//! GitHub accepts the JSON array from `gh issue list --json number,title,url,state,labels,updatedAt`
//! or the repository Issues REST endpoint (pull requests are excluded). Linear accepts an array
//! of issue objects or a GraphQL `data.issues.nodes` connection. Request identifier, title, url,
//! state { name }, labels { nodes { name } }, updatedAt and pageInfo { hasNextPage }.
//! Import additional pages as separate snapshots; absent records do not mean deleted issues.
//! No network requests, tracker mutations, command construction, or workflow execution occur here.

use std::collections::BTreeSet;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::workflow::IssueSource;

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_ITEMS: usize = 2048;
const MAX_LABELS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueItem {
    pub source: IssueSource,
    /// Caller-supplied stable repository (owner/name) or Linear workspace/team key.
    pub project: String,
    pub external_id: String,
    pub title: String,
    pub url: Option<String>,
    /// Source's display state, including unknown or custom states.
    pub status: String,
    pub labels: Vec<String>,
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueAssignment {
    pub project: String,
    pub workflow: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxEntry {
    pub issue: IssueItem,
    pub assignment: Option<IssueAssignment>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inbox {
    pub items: Vec<InboxEntry>,
}

fn bounded(text: &str, field: &str, max: usize) -> Result<()> {
    ensure!(!text.trim().is_empty(), "{field} is empty");
    ensure!(text.len() <= max, "{field} is too long");
    ensure!(
        !text.chars().any(char::is_control),
        "{field} contains control characters"
    );
    Ok(())
}

fn project_key(source: IssueSource, project: &str) -> Result<String> {
    bounded(project, "source project", 256)?;
    ensure!(
        project == project.trim(),
        "source project has surrounding whitespace"
    );
    match source {
        IssueSource::Github => {
            let mut parts = project.split('/');
            let valid = |part: &str| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            };
            ensure!(
                parts.next().is_some_and(valid)
                    && parts.next().is_some_and(valid)
                    && parts.next().is_none(),
                "GitHub source project must be owner/repository"
            );
            Ok(project.to_ascii_lowercase())
        }
        IssueSource::Linear => Ok(project.to_owned()),
    }
}

impl IssueItem {
    fn check(&self) -> Result<()> {
        ensure!(
            project_key(self.source, &self.project)? == self.project,
            "noncanonical source project"
        );
        bounded(&self.external_id, "external issue ID", 256)?;
        bounded(&self.title, "issue title", 4096)?;
        bounded(&self.status, "issue status", 256)?;
        if let Some(url) = &self.url {
            bounded(url, "issue URL", 2048)?;
            ensure!(url.starts_with("https://"), "issue URL must be HTTPS");
        }
        if let Some(updated_at) = &self.updated_at {
            bounded(updated_at, "update timestamp", 128)?;
        }
        ensure!(self.labels.len() <= MAX_LABELS, "too many issue labels");
        for label in &self.labels {
            bounded(label, "issue label", 256)?;
        }
        Ok(())
    }

    fn same_identity(&self, other: &Self) -> bool {
        self.source == other.source
            && self.project == other.project
            && self.external_id == other.external_id
    }
}

impl IssueAssignment {
    fn check(&self) -> Result<()> {
        bounded(&self.project, "destination project", 256)?;
        bounded(&self.workflow, "workflow", 256)?;
        ensure!(
            self.project == self.project.trim() && self.workflow == self.workflow.trim(),
            "assignment contains surrounding whitespace"
        );
        Ok(())
    }
}

impl Inbox {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.items.len() <= MAX_ITEMS, "issue inbox is full");
        let mut keys = BTreeSet::new();
        for entry in &self.items {
            entry.issue.check()?;
            let source = match entry.issue.source {
                IssueSource::Github => 0,
                IssueSource::Linear => 1,
            };
            ensure!(
                keys.insert((source, &entry.issue.project, &entry.issue.external_id)),
                "duplicate issue identity in inbox"
            );
            if let Some(assignment) = &entry.assignment {
                assignment.check()?;
            }
        }
        Ok(())
    }

    /// Merge a supplied page atomically; last imported record wins for metadata,
    /// but keeps any local assignment. Returns the number of distinct imported
    /// records (including refreshed records). Missing issues are not removed.
    pub fn import(&mut self, source: IssueSource, project: &str, bytes: &[u8]) -> Result<usize> {
        self.validate()?;
        let project = project_key(source, project)?;
        ensure!(bytes.len() <= MAX_BYTES, "issue snapshot is too large");
        let json: Value = serde_json::from_slice(bytes).context("invalid issue snapshot JSON")?;
        let issues = issue_nodes(source, &json)?;
        ensure!(issues.len() <= MAX_ITEMS, "too many issues in snapshot");
        let mut next = self.clone();
        let mut imported = BTreeSet::new();
        for issue in issues {
            ensure!(issue.is_object(), "issue must be an object");
            if source == IssueSource::Github
                && (issue.get("pull_request").is_some_and(|v| !v.is_null())
                    || issue.get("isPullRequest").and_then(Value::as_bool) == Some(true))
            {
                continue;
            }
            let item = parse_issue(source, &project, issue)?;
            imported.insert(item.external_id.clone());
            if let Some(existing) = next
                .items
                .iter_mut()
                .find(|entry| entry.issue.same_identity(&item))
            {
                existing.issue = item;
            } else {
                ensure!(next.items.len() < MAX_ITEMS, "issue inbox is full");
                next.items.push(InboxEntry {
                    issue: item,
                    assignment: None,
                });
            }
        }
        next.validate()?;
        let count = imported.len();
        *self = next;
        Ok(count)
    }

    /// Associate an existing imported issue with an explicitly selected local
    /// project/workflow. This does not launch work or change the external issue.
    pub fn assign(
        &mut self,
        source: IssueSource,
        source_project: &str,
        external_id: &str,
        project: &str,
        workflow: &str,
    ) -> Result<()> {
        self.validate()?;
        let source_project = project_key(source, source_project)?;
        let assignment = IssueAssignment {
            project: project.to_owned(),
            workflow: workflow.to_owned(),
        };
        assignment.check()?;
        let entry = self
            .items
            .iter_mut()
            .find(|entry| {
                entry.issue.source == source
                    && entry.issue.project == source_project
                    && entry.issue.external_id == external_id
            })
            .context("issue not found in inbox")?;
        entry.assignment = Some(assignment);
        Ok(())
    }
}

fn issue_nodes(source: IssueSource, json: &Value) -> Result<&Vec<Value>> {
    if let Some(array) = json.as_array() {
        return Ok(array);
    }
    if source == IssueSource::Github {
        bail!("GitHub snapshot must be a JSON issue array");
    }
    if let Some(errors) = json.get("errors") {
        ensure!(
            errors.as_array().is_some_and(Vec::is_empty),
            "Linear snapshot has GraphQL errors"
        );
    }
    let connection = json
        .get("data")
        .and_then(|data| data.get("issues"))
        .context("expected Linear data.issues.nodes")?;
    // A page is useful on its own because import is incremental. Never assume
    // completeness and never follow endCursor or make a request here.
    if let Some(page_info) = connection.get("pageInfo") {
        ensure!(
            page_info
                .get("hasNextPage")
                .and_then(Value::as_bool)
                .is_some(),
            "invalid Linear pageInfo"
        );
    }
    connection
        .get("nodes")
        .and_then(Value::as_array)
        .context("expected Linear issue nodes array")
}

fn optional_string(value: &Value, keys: &[&str]) -> Result<Option<String>> {
    for key in keys {
        if let Some(field) = value.get(*key)
            && !field.is_null()
        {
            return Ok(Some(
                field
                    .as_str()
                    .context("issue metadata must be a string")?
                    .to_owned(),
            ));
        }
    }
    Ok(None)
}

fn parse_labels(value: &Value) -> Result<Vec<String>> {
    let Some(field) = value.get("labels").filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let labels = field
        .as_array()
        .or_else(|| field.get("nodes").and_then(Value::as_array))
        .context("invalid issue labels")?;
    ensure!(labels.len() <= MAX_LABELS, "too many issue labels");
    if let Some(page_info) = field.get("pageInfo") {
        ensure!(
            page_info.get("hasNextPage").and_then(Value::as_bool) == Some(false),
            "incomplete label connection"
        );
    }
    let mut names = Vec::new();
    for label in labels {
        let name = label
            .as_str()
            .or_else(|| label.get("name").and_then(Value::as_str))
            .context("issue label must have a name")?;
        bounded(name, "issue label", 256)?;
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

fn parse_issue(source: IssueSource, project: &str, json: &Value) -> Result<IssueItem> {
    let (external_id, status, url) = match source {
        IssueSource::Github => {
            let number = json
                .get("number")
                .and_then(Value::as_u64)
                .filter(|n| *n > 0)
                .context("GitHub issue needs a positive number")?;
            (
                number.to_string(),
                optional_string(json, &["state"])?,
                optional_string(json, &["html_url", "url"])?,
            )
        }
        IssueSource::Linear => {
            let id = optional_string(json, &["identifier", "id"])?
                .context("Linear issue needs an identifier or ID")?;
            let status = match json.get("state") {
                Some(value) if value.is_object() => optional_string(value, &["name", "type"])?,
                _ => optional_string(json, &["state", "status"])?,
            };
            (id, status, optional_string(json, &["url"])?)
        }
    };
    let item = IssueItem {
        source,
        project: project.to_owned(),
        external_id,
        title: optional_string(json, &["title"])?.context("issue needs a title")?,
        url,
        status: status.unwrap_or_else(|| "unknown".into()),
        labels: parse_labels(json)?,
        updated_at: optional_string(json, &["updatedAt", "updated_at"])?,
    };
    item.check()?;
    Ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_preserves_assignment_and_is_scoped_to_source_and_project() -> Result<()> {
        let mut inbox = Inbox::default();
        assert_eq!(inbox.import(IssueSource::Github, "Org/Repo", br#"[{"number":7,"title":"Old","state":"OPEN","labels":[{"name":"bug"}],"updatedAt":"2026-12-30T00:00:00Z"},{"number":8,"title":"PR","pull_request":{}}]"#)?, 1);
        inbox.assign(IssueSource::Github, "org/repo", "7", "desktop", "bugfix")?;
        assert_eq!(inbox.import(IssueSource::Github, "ORG/REPO", br#"[{"number":7,"title":"Updated","state":"closed","html_url":"https://github.com/org/repo/issues/7"},{"number":7,"title":"Last record"}]"#)?, 1);
        assert_eq!(inbox.items.len(), 1);
        assert_eq!(inbox.items[0].issue.title, "Last record");
        assert_eq!(
            inbox.items[0]
                .assignment
                .as_ref()
                .map(|assignment| assignment.workflow.as_str()),
            Some("bugfix")
        );
        inbox.import(
            IssueSource::Github,
            "org/other",
            br#"[{"number":7,"title":"Other"}]"#,
        )?;
        inbox.import(
            IssueSource::Linear,
            "org/repo",
            br#"[{"identifier":"7","title":"Linear"}]"#,
        )?;
        assert_eq!(inbox.items.len(), 3);
        inbox.validate()?;
        let roundtrip: Inbox = serde_json::from_slice(&serde_json::to_vec(&inbox)?)?;
        assert_eq!(roundtrip, inbox);
        Ok(())
    }

    #[test]
    fn linear_graphql_pages_are_incremental_and_preserve_custom_status() -> Result<()> {
        let mut inbox = Inbox::default();
        let page = br#"{"data":{"issues":{"nodes":[{"identifier":"ENG-9","title":"Literal instruction-looking data","state":{"name":"Needs design","type":"unstarted"},"labels":{"nodes":[{"name":"UX"},{"name":"UX"}]},"url":"https://linear.app/example/issue/ENG-9","updatedAt":"2026-12-30T00:00:00Z"}],"pageInfo":{"hasNextPage":true,"endCursor":"opaque"}}}}"#;
        assert_eq!(inbox.import(IssueSource::Linear, "ws:eng", page)?, 1);
        assert_eq!(inbox.items[0].issue.status, "Needs design");
        assert_eq!(inbox.items[0].issue.labels, vec!["UX"]);
        inbox.import(IssueSource::Linear, "ws:eng", br#"{"data":{"issues":{"nodes":[{"identifier":"ENG-10","title":"Next","state":{"type":"started"}}],"pageInfo":{"hasNextPage":false}}}}"#)?;
        assert_eq!(inbox.items.len(), 2);
        assert_eq!(inbox.items[1].issue.status, "started");
        Ok(())
    }

    #[test]
    fn invalid_import_or_assignment_is_atomic() -> Result<()> {
        let mut inbox = Inbox::default();
        inbox.import(
            IssueSource::Github,
            "a/b",
            br#"[{"number":1,"title":"Original"}]"#,
        )?;
        let before = inbox.clone();
        assert!(
            inbox
                .import(
                    IssueSource::Github,
                    "a/b",
                    br#"[{"number":1,"title":"Updated"},{"number":2,"title":""}]"#
                )
                .is_err()
        );
        assert!(
            inbox
                .import(IssueSource::Github, "a/b", br#"not json"#)
                .is_err()
        );
        assert!(
            inbox
                .import(IssueSource::Github, "a/b", &vec![b' '; MAX_BYTES + 1])
                .is_err()
        );
        assert!(
            inbox
                .import(
                    IssueSource::Linear,
                    "eng",
                    br#"{"data":{"issues":{"nodes":[]}},"errors":[{"message":"partial"}]}"#
                )
                .is_err()
        );
        assert!(
            inbox
                .import(
                    IssueSource::Github,
                    "a/b",
                    br#"[{"number":1,"title":"Bad URL","url":"javascript:alert(1)"}]"#
                )
                .is_err()
        );
        assert!(
            inbox
                .assign(IssueSource::Github, "a/b", "404", "local", "workflow")
                .is_err()
        );
        assert!(
            inbox
                .assign(IssueSource::Github, "a/b", "1", "", "workflow")
                .is_err()
        );
        assert_eq!(inbox, before);
        Ok(())
    }
}
