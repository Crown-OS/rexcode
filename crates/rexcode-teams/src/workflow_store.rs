//! Local catalog and pending proposals. A proposal is a frozen plan for
//! review, not authorization to execute. Team state is authoritative for
//! approval, execution, and integration.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::inbox::Inbox;
use crate::workflow::{
    IssueSource, Project, Proposal, Specialist, Trigger, WorkflowEvent, WorkflowTemplate,
};

const VERSION: u32 = 1;
const MAX_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CATALOG_ITEMS: usize = 256;
const MAX_PROPOSALS: usize = 4096;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// A pending (or handed off) proposal. The optional run ID is a link to an
/// existing team run, not evidence that the run was approved or completed.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueuedProposal {
    pub proposal: Proposal,
    #[serde(default)]
    pub team_run_id: Option<String>,
}

/// User-configured read-only first-page issue subscription. Enabling it
/// permits local review proposals, not external issue mutations or execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackerSubscription {
    pub id: String,
    pub source: IssueSource,
    pub source_project: String,
    #[serde(default)]
    pub linear_team_key: Option<String>,
    pub project: String,
    pub workflow: String,
    #[serde(default)]
    pub enabled: bool,
    pub interval_seconds: u64,
    pub limit: usize,
    pub accepted_statuses: Vec<String>,
    #[serde(default)]
    pub required_labels: Vec<String>,
}

/// The last successful refresh is stored separately from editable config.
/// Changing a subscription invalidates this snapshot for cadence purposes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionRefresh {
    pub config: TrackerSubscription,
    pub last_refresh_unix_seconds: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubscriptionRefreshResult {
    pub imported: usize,
    pub proposed: usize,
    pub skipped: usize,
}

fn subscription_filter(values: &[String], required: bool) -> Result<()> {
    ensure!(
        !required || !values.is_empty(),
        "accepted statuses must not be empty"
    );
    ensure!(values.len() <= 64, "too many subscription filter values");
    let mut unique = BTreeSet::new();
    for value in values {
        ensure!(
            !value.is_empty()
                && value.len() <= 256
                && value == value.trim()
                && !value.chars().any(char::is_control),
            "invalid subscription filter value"
        );
        ensure!(
            unique.insert(value.to_ascii_lowercase()),
            "duplicate subscription filter value"
        );
    }
    Ok(())
}

impl TrackerSubscription {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=48).contains(&self.id.len())
                && self
                    .id
                    .starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
                && self.id.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'-' | b'_')),
            "invalid subscription identifier"
        );
        // Use the inbox's source-project checks without requiring network IO.
        Inbox::default().import(self.source, &self.source_project, b"[]")?;
        match self.source {
            IssueSource::Github => {
                ensure!(
                    self.source_project == self.source_project.to_ascii_lowercase(),
                    "GitHub source project must be lowercase"
                );
                ensure!(
                    self.source_project
                        .split('/')
                        .all(|part| !matches!(part, "." | "..") && !part.starts_with('-')),
                    "invalid GitHub repository segment"
                );
                ensure!(
                    self.linear_team_key.is_none(),
                    "GitHub subscription cannot have a Linear team key"
                );
            }
            IssueSource::Linear => {
                let key = self
                    .linear_team_key
                    .as_deref()
                    .context("Linear subscription needs a team key")?;
                ensure!(
                    (1..=64).contains(&key.len())
                        && key
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
                    "invalid Linear team key"
                );
                let (workspace, scoped_key) = self
                    .source_project
                    .split_once(':')
                    .context("Linear source project must be workspace:TEAM")?;
                ensure!(
                    !workspace.trim().is_empty()
                        && workspace == workspace.trim()
                        && scoped_key == key,
                    "Linear source project must match the configured team key"
                );
            }
        }
        ensure!(
            self.interval_seconds >= 60,
            "subscription interval must be at least 60 seconds"
        );
        ensure!(
            (1..=100).contains(&self.limit),
            "subscription limit must be 1 through 100"
        );
        subscription_filter(&self.accepted_statuses, true)?;
        subscription_filter(&self.required_labels, false)?;
        Ok(())
    }

    fn matches(&self, issue: &crate::inbox::IssueItem) -> bool {
        self.accepted_statuses
            .iter()
            .any(|status| status.eq_ignore_ascii_case(&issue.status))
            && self.required_labels.iter().all(|required| {
                issue
                    .labels
                    .iter()
                    .any(|label| required.eq_ignore_ascii_case(label))
            })
    }
}

/// The catalog is versioned separately from the persisted team-run state.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub version: u32,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub specialists: Vec<Specialist>,
    #[serde(default)]
    pub templates: Vec<WorkflowTemplate>,
    #[serde(default)]
    pub proposals: Vec<QueuedProposal>,
    #[serde(default)]
    pub inbox: Inbox,
    #[serde(default)]
    pub subscriptions: Vec<TrackerSubscription>,
    #[serde(default)]
    pub subscription_refreshes: BTreeMap<String, SubscriptionRefresh>,
    #[serde(default)]
    pub subscription_cursor: Option<String>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            version: VERSION,
            projects: Vec::new(),
            specialists: Vec::new(),
            templates: Vec::new(),
            proposals: Vec::new(),
            inbox: Inbox::default(),
            subscriptions: Vec::new(),
            subscription_refreshes: BTreeMap::new(),
            subscription_cursor: None,
        }
    }
}

fn check_run_id(run_id: &str) -> Result<()> {
    ensure!(
        !run_id.is_empty()
            && run_id.len() <= 128
            && run_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')),
        "invalid team run identifier"
    );
    Ok(())
}

fn validate_proposal(proposal: &Proposal) -> Result<()> {
    for id in [&proposal.project_id, &proposal.workflow_id] {
        ensure!(
            (1..=48).contains(&id.len())
                && id.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'-' | b'_')),
            "invalid proposal identifier"
        );
    }
    let prefix = format!("{}/{}/", proposal.project_id, proposal.workflow_id);
    ensure!(
        proposal.dedup_key.len() <= 1024
            && proposal.dedup_key.starts_with(&prefix)
            && proposal.dedup_key.len() > prefix.len()
            && !proposal.dedup_key.chars().any(char::is_control),
        "invalid proposal deduplication key"
    );
    crate::workflow::validate_repository(proposal.repository.as_deref())?;
    proposal.plan.validate()
}

impl Catalog {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.version == VERSION,
            "unsupported workflow catalog version {}",
            self.version
        );
        ensure!(
            self.projects.len() <= MAX_CATALOG_ITEMS
                && self.specialists.len() <= MAX_CATALOG_ITEMS
                && self.templates.len() <= MAX_CATALOG_ITEMS,
            "workflow catalog limit exceeded"
        );
        ensure!(
            self.proposals.len() <= MAX_PROPOSALS,
            "proposal limit exceeded"
        );
        let mut project_ids = BTreeSet::new();
        for project in &self.projects {
            project.validate()?;
            ensure!(
                project_ids.insert(&project.id),
                "duplicate project ID {}",
                project.id
            );
        }
        let mut specialist_ids = BTreeSet::new();
        for specialist in &self.specialists {
            specialist.validate()?;
            ensure!(
                specialist_ids.insert(&specialist.id),
                "duplicate specialist ID {}",
                specialist.id
            );
        }
        let mut workflow_ids = BTreeSet::new();
        for template in &self.templates {
            ensure!(
                workflow_ids.insert(&template.id),
                "duplicate workflow ID {}",
                template.id
            );
            let project = self
                .projects
                .iter()
                .find(|project| project.id == template.project_id)
                .context("workflow refers to a missing project")?;
            template.plan(project, &self.specialists)?;
        }
        let mut dedup_keys = BTreeSet::new();
        let mut run_ids = BTreeSet::new();
        for queued in &self.proposals {
            // Proposals are immutable snapshots: later edits to, or deletion
            // of, a template must not silently change historical plans.
            validate_proposal(&queued.proposal)?;
            ensure!(
                dedup_keys.insert(&queued.proposal.dedup_key),
                "duplicate proposal key"
            );
            if let Some(run_id) = &queued.team_run_id {
                check_run_id(run_id)?;
                ensure!(
                    run_ids.insert(run_id),
                    "team run already linked to a proposal"
                );
            }
        }
        ensure!(
            self.subscriptions.len() <= MAX_CATALOG_ITEMS,
            "subscription limit exceeded"
        );
        ensure!(
            self.subscription_refreshes.len() <= MAX_CATALOG_ITEMS,
            "subscription refresh metadata limit exceeded"
        );
        if let Some(cursor) = &self.subscription_cursor {
            ensure!(
                (1..=48).contains(&cursor.len())
                    && cursor.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
                    && cursor.bytes().all(|b| b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || matches!(b, b'-' | b'_')),
                "invalid subscription rotation cursor"
            );
        }
        let mut subscription_ids = BTreeSet::new();
        for subscription in &self.subscriptions {
            subscription.validate()?;
            ensure!(
                subscription_ids.insert(&subscription.id),
                "duplicate subscription ID"
            );
            ensure!(self.templates.iter().any(|template| template.id == subscription.workflow
                && template.project_id == subscription.project
                && matches!(template.trigger, Trigger::Issue { source } if source == subscription.source)),
                "subscription refers to a missing workflow, another project, or mismatched issue source");
        }
        for (id, refresh) in &self.subscription_refreshes {
            ensure!(id == &refresh.config.id, "subscription refresh ID mismatch");
            refresh.config.validate()?;
        }
        self.inbox.validate()?;
        for entry in &self.inbox.items {
            if let Some(assignment) = &entry.assignment {
                ensure!(
                    self.templates
                        .iter()
                        .any(|template| template.id == assignment.workflow
                            && template.project_id == assignment.project
                            && matches!(template.trigger, Trigger::Issue { source } if source == entry.issue.source)),
                    "issue assignment refers to a missing workflow, another project, or mismatched issue source"
                );
            }
        }
        Ok(())
    }

    /// Missing catalog means new installation. Malformed and unsupported
    /// files return an error instead of being replaced with empty state.
    pub fn load(path: &Path) -> Result<Self> {
        match fs::symlink_metadata(path) {
            Ok(metadata) => ensure!(metadata.is_file(), "catalog is not a regular file"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).context("could not inspect workflow catalog"),
        }
        let mut file = File::open(path).context("could not open workflow catalog")?;
        ensure!(file.metadata()?.is_file(), "catalog is not a regular file");
        let mut bytes = Vec::new();
        (&mut file).take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_BYTES,
            "workflow catalog exceeds size limit"
        );
        let catalog: Self =
            serde_json::from_slice(&bytes).context("invalid workflow catalog JSON")?;
        catalog.validate()?;
        Ok(catalog)
    }

    /// For a single writer. For read-modify-write operations use `edit` so
    /// two processes cannot race to insert the same proposal.
    pub fn save(&self, path: &Path) -> Result<()> {
        with_catalog_lock(path, || self.save_locked(path))
    }

    fn save_locked(&self, path: &Path) -> Result<()> {
        // Never silently overwrite a corrupt or unsupported catalog.
        Self::load(path)?;
        self.validate()?;
        let bytes = serde_json::to_vec_pretty(self)?;
        ensure!(
            bytes.len() as u64 <= MAX_BYTES,
            "workflow catalog exceeds size limit"
        );
        let parent = containing_dir(path);
        let name = path
            .file_name()
            .context("catalog path needs a file name")?
            .to_string_lossy();
        let (temp, mut file) = loop {
            let count = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let temp = parent.join(format!(".{name}.{}.{}.tmp", std::process::id(), count));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)
            {
                Ok(file) => break (temp, file),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error).context("could not create catalog temporary file"),
            }
        };
        let written = (|| -> Result<()> {
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, path).context("could not replace workflow catalog")?;
            File::open(parent)?.sync_all()?;
            Ok(())
        })();
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        written
    }

    /// Serialize an entire local read-modify-write transaction across
    /// cooperating processes. The lock releases automatically on process exit.
    pub fn edit<T>(path: &Path, edit: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        with_catalog_lock(path, || {
            let mut catalog = Self::load(path)?;
            let result = edit(&mut catalog)?;
            catalog.save_locked(path)?;
            Ok(result)
        })
    }

    pub fn add_proposal(&mut self, proposal: Proposal) -> Result<bool> {
        validate_proposal(&proposal)?;
        if self
            .proposals
            .iter()
            .any(|queued| queued.proposal.dedup_key == proposal.dedup_key)
        {
            return Ok(false);
        }
        ensure!(
            self.proposals.len() < MAX_PROPOSALS,
            "proposal limit exceeded"
        );
        self.proposals.push(QueuedProposal {
            proposal,
            team_run_id: None,
        });
        Ok(true)
    }

    pub fn propose(&mut self, workflow_id: &str, event: WorkflowEvent) -> Result<bool> {
        let template = self
            .templates
            .iter()
            .find(|template| template.id == workflow_id)
            .context("unknown workflow")?;
        let project = self
            .projects
            .iter()
            .find(|project| project.id == template.project_id)
            .context("workflow refers to a missing project")?;
        let proposal = template.propose(project, &self.specialists, event)?;
        self.add_proposal(proposal)
    }

    /// Create at most one review proposal for each scheduled workflow's
    /// current time bucket. This neither runs nor approves the workflow.
    pub fn tick(&mut self, now_unix_seconds: u64) -> Result<usize> {
        let workflows: Vec<_> = self
            .templates
            .iter()
            .filter(|template| matches!(template.trigger, Trigger::Schedule { .. }))
            .map(|template| template.id.clone())
            .collect();
        let mut next = self.clone();
        let mut inserted = 0;
        for workflow in workflows {
            if next.propose(&workflow, WorkflowEvent::Schedule { now_unix_seconds })? {
                inserted += 1;
            }
        }
        *self = next;
        Ok(inserted)
    }

    /// Explicitly assign an existing imported issue to a matching template
    /// and generate a review proposal. Failed assignment changes no state.
    pub fn assign_issue(
        &mut self,
        source: IssueSource,
        source_project: &str,
        external_id: &str,
        project: &str,
        workflow: &str,
    ) -> Result<bool> {
        let template = self
            .templates
            .iter()
            .find(|template| template.id == workflow)
            .context("unknown workflow")?;
        ensure!(
            template.project_id == project,
            "workflow belongs to another project"
        );
        ensure!(
            matches!(template.trigger, Trigger::Issue { source: expected } if expected == source),
            "workflow must have a matching issue trigger"
        );
        let mut next = self.clone();
        next.inbox
            .assign(source, source_project, external_id, project, workflow)?;
        let source_project = match source {
            IssueSource::Github => source_project.to_ascii_lowercase(),
            IssueSource::Linear => source_project.to_owned(),
        };
        let issue = &next
            .inbox
            .items
            .iter()
            .find(|entry| {
                entry.issue.source == source
                    && entry.issue.project == source_project
                    && entry.issue.external_id == external_id
            })
            .context("assigned issue not found")?
            .issue;
        // Length prefix distinguishes equal issue identifiers under separate
        // repository/team keys without ambiguities at the boundary.
        let event = WorkflowEvent::Issue {
            source,
            external_id: format!("{}:{source_project}{external_id}", source_project.len()),
            title: issue.title.clone(),
            url: issue.url.clone().unwrap_or_default(),
        };
        let inserted = next.propose(workflow, event)?;
        next.validate()?;
        *self = next;
        Ok(inserted)
    }

    fn subscription_due(&self, subscription: &TrackerSubscription, now: u64) -> bool {
        subscription.enabled
            && self
                .subscription_refreshes
                .get(&subscription.id)
                .filter(|refresh| refresh.config == *subscription)
                .is_none_or(|refresh| {
                    now.checked_sub(refresh.last_refresh_unix_seconds)
                        .is_some_and(|elapsed| elapsed >= subscription.interval_seconds)
                })
    }

    /// Return enabled due configurations for a caller to fetch outside the lock.
    pub fn due_subscriptions(&self, now: u64) -> Result<Vec<TrackerSubscription>> {
        self.validate()?;
        let mut due: Vec<_> = self
            .subscriptions
            .iter()
            .filter(|subscription| self.subscription_due(subscription, now))
            .cloned()
            .collect();
        due.sort_by_key(|subscription| {
            self.subscription_refreshes
                .get(&subscription.id)
                .filter(|refresh| refresh.config == *subscription)
                .map(|refresh| refresh.last_refresh_unix_seconds)
        });
        Ok(due)
    }

    /// Select a bounded round-robin batch for fetching outside the lock.
    /// Persist only a rotation cursor, never success or a run reservation;
    /// failed or interrupted fetches remain due on a subsequent pass.
    pub fn claim_due_subscriptions(
        &mut self,
        now: u64,
        limit: usize,
    ) -> Result<Vec<TrackerSubscription>> {
        self.validate()?;
        ensure!(
            limit > 0 && limit <= MAX_CATALOG_ITEMS,
            "invalid due subscription batch limit"
        );
        let start = self
            .subscription_cursor
            .as_ref()
            .and_then(|cursor| self.subscriptions.iter().position(|sub| sub.id == *cursor))
            .map_or(0, |index| index + 1);
        let due: Vec<_> = self
            .subscriptions
            .iter()
            .cycle()
            .skip(start)
            .take(self.subscriptions.len())
            .filter(|subscription| self.subscription_due(subscription, now))
            .take(limit)
            .cloned()
            .collect();
        if let Some(last) = due.last() {
            self.subscription_cursor = Some(last.id.clone());
        }
        Ok(due)
    }

    /// Apply a freshly fetched first page only if its exact subscription is
    /// still enabled and due. Never reassign a previously assigned issue to
    /// another workflow, launch agents, or mutate a remote tracker.
    pub fn apply_subscription_page(
        &mut self,
        id: &str,
        expected_config: &TrackerSubscription,
        now: u64,
        bytes: &[u8],
    ) -> Result<SubscriptionRefreshResult> {
        self.validate()?;
        let subscription = self
            .subscriptions
            .iter()
            .find(|subscription| subscription.id == id)
            .context("unknown subscription")?;
        ensure!(
            subscription == expected_config,
            "subscription changed since fetch"
        );
        ensure!(
            self.subscription_due(subscription, now),
            "subscription is disabled or not due"
        );
        let mut fresh = Inbox::default();
        let imported = fresh.import(subscription.source, &subscription.source_project, bytes)?;
        ensure!(
            imported <= subscription.limit,
            "subscription page exceeds configured limit"
        );
        if let Some(team_key) = &subscription.linear_team_key {
            // Linear snapshots from the configured query include identifiers,
            // not just UUIDs. Verify that a supplied page is team-scoped too.
            let prefix = format!("{}-", team_key.to_ascii_uppercase());
            ensure!(
                fresh.items.iter().all(|entry| {
                    let identifier = entry.issue.external_id.to_ascii_uppercase();
                    identifier.strip_prefix(&prefix).is_some_and(|suffix| {
                        !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
                    })
                }),
                "Linear page contains identifiers outside the configured team"
            );
        }
        let mut next = self.clone();
        next.inbox
            .import(subscription.source, &subscription.source_project, bytes)?;
        let mut result = SubscriptionRefreshResult {
            imported,
            ..SubscriptionRefreshResult::default()
        };
        for fresh_entry in fresh.items {
            let issue = fresh_entry.issue;
            if !subscription.matches(&issue) {
                result.skipped += 1;
                continue;
            }
            let assigned = next
                .inbox
                .items
                .iter()
                .find(|entry| {
                    entry.issue.source == issue.source
                        && entry.issue.project == issue.project
                        && entry.issue.external_id == issue.external_id
                })
                .context("fresh issue missing from merged inbox")?
                .assignment
                .as_ref();
            if assigned.is_some_and(|assignment| {
                assignment.project != subscription.project
                    || assignment.workflow != subscription.workflow
            }) {
                result.skipped += 1;
                continue;
            }
            if next.assign_issue(
                issue.source,
                &issue.project,
                &issue.external_id,
                &subscription.project,
                &subscription.workflow,
            )? {
                result.proposed += 1;
            }
        }
        // Retain metadata only for current subscription IDs; historical plans
        // and existing inbox assignments are independent of subscriptions.
        let ids: BTreeSet<_> = next
            .subscriptions
            .iter()
            .map(|sub| sub.id.clone())
            .collect();
        next.subscription_refreshes.retain(|id, _| ids.contains(id));
        next.subscription_refreshes.insert(
            id.to_owned(),
            SubscriptionRefresh {
                config: subscription.clone(),
                last_refresh_unix_seconds: now,
            },
        );
        next.validate()?;
        *self = next;
        Ok(result)
    }

    /// Link a proposal to a run the caller has already created explicitly.
    /// Neither this method nor the catalog grants any Team authorization.
    pub fn record_handoff(&mut self, key: &str, run_id: &str) -> Result<()> {
        check_run_id(run_id)?;
        ensure!(
            !self
                .proposals
                .iter()
                .any(|queued| queued.proposal.dedup_key != key
                    && queued.team_run_id.as_deref() == Some(run_id)),
            "team run already linked to another proposal"
        );
        let queued = self
            .proposals
            .iter_mut()
            .find(|queued| queued.proposal.dedup_key == key)
            .context("unknown proposal")?;
        ensure!(
            queued
                .team_run_id
                .as_deref()
                .is_none_or(|existing| existing == run_id),
            "proposal already linked to a different run"
        );
        queued.team_run_id = Some(run_id.to_owned());
        Ok(())
    }
}

fn containing_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn lock_path(path: &Path) -> Result<PathBuf> {
    let mut name = path
        .file_name()
        .context("catalog path needs a file name")?
        .to_os_string();
    name.push(".lock");
    Ok(containing_dir(path).join(name))
}

fn with_catalog_lock<T>(path: &Path, operation: impl FnOnce() -> Result<T>) -> Result<T> {
    fs::create_dir_all(containing_dir(path)).context("could not create catalog directory")?;
    let lock_path = lock_path(path)?;
    if let Ok(metadata) = fs::symlink_metadata(&lock_path) {
        ensure!(metadata.is_file(), "catalog lock is not a regular file");
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(lock_path)
        .context("could not open catalog lock")?;
    ensure!(
        lock.metadata()?.is_file(),
        "catalog lock is not a regular file"
    );
    lock.lock().context("could not lock workflow catalog")?;
    operation()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::WorkflowStep;
    use tempfile::tempdir;

    fn catalog() -> Catalog {
        Catalog {
            projects: vec![Project {
                id: "demo".into(),
                name: "Demo".into(),
                context: "Use the test fixture.".into(),
                repository: None,
            }],
            specialists: vec![Specialist {
                id: "qa".into(),
                name: "QA".into(),
                guidance: "Verify findings.".into(),
            }],
            templates: vec![WorkflowTemplate {
                id: "audit".into(),
                name: "Audit".into(),
                project_id: "demo".into(),
                trigger: Trigger::Schedule {
                    interval_seconds: 60,
                },
                steps: vec![WorkflowStep {
                    id: "verify".into(),
                    specialist_id: "qa".into(),
                    files: vec!["src/".into()],
                    depends_on: vec![],
                    prompt: "Inspect the local fixture.".into(),
                    checks: vec![vec!["cargo".into(), "test".into()]],
                    commit: None,
                }],
                max_writers: 1,
                timeout_seconds: 60,
                checks: vec![],
            }],
            ..Catalog::default()
        }
    }

    fn event(now_unix_seconds: u64) -> WorkflowEvent {
        WorkflowEvent::Schedule { now_unix_seconds }
    }

    #[test]
    fn durable_dedup_and_explicit_run_link() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("workflows.json");
        assert!(Catalog::load(&path)?.templates.is_empty());
        catalog().save(&path)?;
        assert!(Catalog::edit(&path, |catalog| catalog.propose("audit", event(60)))?);
        assert!(!Catalog::edit(&path, |catalog| catalog.propose("audit", event(119)))?);
        assert!(Catalog::edit(&path, |catalog| catalog.propose("audit", event(120)))?);
        Catalog::edit(&path, |catalog| {
            let key = catalog.proposals[0].proposal.dedup_key.clone();
            let another = catalog.proposals[1].proposal.dedup_key.clone();
            catalog.record_handoff(&key, "run-1")?;
            catalog.record_handoff(&key, "run-1")?;
            assert!(catalog.record_handoff(&key, "run-2").is_err());
            assert!(catalog.record_handoff(&another, "run-1").is_err());
            Ok(())
        })?;
        let stored = Catalog::load(&path)?;
        assert_eq!(stored.proposals.len(), 2);
        assert_eq!(stored.proposals[0].team_run_id.as_deref(), Some("run-1"));
        assert_eq!(stored.proposals[1].team_run_id, None);
        Ok(())
    }

    #[test]
    fn corrupt_or_future_catalog_is_never_overwritten() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("catalog.json");
        for bytes in [b"not JSON".as_slice(), br#"{"version":999}"#.as_slice()] {
            fs::write(&path, bytes)?;
            assert!(Catalog::load(&path).is_err());
            assert!(catalog().save(&path).is_err());
            assert_eq!(fs::read(&path)?, bytes);
        }
        Ok(())
    }

    #[test]
    fn invalid_edit_rolls_back_and_snapshot_survives_template_edits() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("catalog.json");
        let mut original = catalog();
        original.propose("audit", event(60))?;
        original.save(&path)?;
        let bytes = fs::read(&path)?;
        let invalid = Catalog::edit(&path, |catalog| {
            catalog.projects.push(catalog.projects[0].clone());
            Ok(())
        });
        assert!(invalid.is_err());
        assert_eq!(fs::read(&path)?, bytes);
        Catalog::edit(&path, |catalog| {
            catalog.templates[0].steps[0].prompt = "A later edit".into();
            Ok(())
        })?;
        let loaded = Catalog::load(&path)?;
        assert!(
            loaded.proposals[0].proposal.plan.tasks[0]
                .prompt
                .contains("Inspect the local fixture.")
        );
        assert!(
            !loaded.proposals[0].proposal.plan.tasks[0]
                .prompt
                .contains("A later edit")
        );
        Ok(())
    }

    #[test]
    fn issue_assignments_must_match_project_and_trigger_source() -> Result<()> {
        use crate::workflow::IssueSource;
        let mut catalog = catalog();
        catalog.inbox.import(
            IssueSource::Github,
            "org/demo",
            br#"[{"number":1,"title":"Example"}]"#,
        )?;
        catalog
            .inbox
            .assign(IssueSource::Github, "org/demo", "1", "demo", "missing")?;
        assert!(catalog.validate().is_err());
        catalog
            .inbox
            .assign(IssueSource::Github, "org/demo", "1", "demo", "audit")?;
        assert!(catalog.validate().is_err()); // schedule, not issue
        catalog.templates[0].trigger = Trigger::Issue {
            source: IssueSource::Linear,
        };
        assert!(catalog.validate().is_err());
        catalog.templates[0].trigger = Trigger::Issue {
            source: IssueSource::Github,
        };
        catalog.validate()?;
        catalog
            .inbox
            .assign(IssueSource::Github, "org/demo", "1", "other", "audit")?;
        assert!(catalog.validate().is_err());
        Ok(())
    }

    #[test]
    fn due_ticks_and_assignment_are_idempotent_without_approval() -> Result<()> {
        let mut catalog = catalog();
        assert_eq!(catalog.tick(61)?, 1);
        assert_eq!(catalog.tick(119)?, 0);
        assert_eq!(catalog.tick(120)?, 1);
        catalog.templates[0].trigger = Trigger::Issue {
            source: IssueSource::Github,
        };
        catalog.inbox.import(
            IssueSource::Github,
            "org/one",
            br#"[{"number":1,"title":"Untrusted title"}]"#,
        )?;
        catalog.inbox.import(
            IssueSource::Github,
            "org/two",
            br#"[{"number":1,"title":"Other title"}]"#,
        )?;
        assert!(
            catalog
                .assign_issue(IssueSource::Github, "org/one", "1", "other", "audit")
                .is_err()
        );
        assert!(
            catalog
                .inbox
                .items
                .iter()
                .all(|entry| entry.assignment.is_none())
        );
        assert!(catalog.assign_issue(IssueSource::Github, "ORG/ONE", "1", "demo", "audit")?);
        assert!(!catalog.assign_issue(IssueSource::Github, "org/one", "1", "demo", "audit")?);
        assert!(catalog.assign_issue(IssueSource::Github, "org/two", "1", "demo", "audit")?);
        assert_eq!(catalog.proposals.len(), 4);
        assert!(
            catalog
                .proposals
                .iter()
                .all(|queued| queued.team_run_id.is_none())
        );
        assert!(
            !catalog.proposals[2].proposal.plan.tasks[0]
                .prompt
                .contains("Untrusted title")
        );
        Ok(())
    }

    fn tracker_catalog() -> Catalog {
        let mut catalog = catalog();
        catalog.templates[0].trigger = Trigger::Issue {
            source: IssueSource::Github,
        };
        catalog.subscriptions.push(TrackerSubscription {
            id: "watch".into(),
            source: IssueSource::Github,
            source_project: "org/repo".into(),
            linear_team_key: None,
            project: "demo".into(),
            workflow: "audit".into(),
            enabled: true,
            interval_seconds: 60,
            limit: 10,
            accepted_statuses: vec!["open".into()],
            required_labels: vec!["Bug".into()],
        });
        catalog
    }

    #[test]
    fn subscription_cadence_filters_and_stale_configuration() -> Result<()> {
        let mut catalog = tracker_catalog();
        assert_eq!(catalog.due_subscriptions(0)?.len(), 1);
        let expected = catalog.subscriptions[0].clone();
        let page = br#"[{"number":1,"title":"New","state":"OPEN","labels":[{"name":"bug"}]},{"number":2,"title":"No label","state":"open"},{"number":3,"title":"Closed","state":"closed","labels":[{"name":"Bug"}]}]"#;
        let result = catalog.apply_subscription_page("watch", &expected, 100, page)?;
        assert_eq!(
            (result.imported, result.proposed, result.skipped),
            (3, 1, 2)
        );
        assert_eq!(catalog.proposals.len(), 1);
        assert!(catalog.proposals[0].team_run_id.is_none());
        assert!(catalog.due_subscriptions(159)?.is_empty());
        assert!(catalog.due_subscriptions(99)?.is_empty());
        assert_eq!(catalog.due_subscriptions(160)?.len(), 1);
        let result = catalog.apply_subscription_page("watch", &expected, 160, page)?;
        assert_eq!(result.proposed, 0);
        let before = serde_json::to_string(&catalog)?;
        assert!(
            catalog
                .apply_subscription_page("watch", &expected, 220, b"invalid")
                .is_err()
        );
        assert_eq!(serde_json::to_string(&catalog)?, before);
        catalog.subscriptions[0].limit = 2;
        assert!(
            catalog
                .apply_subscription_page("watch", &expected, 220, page)
                .is_err()
        );
        assert_eq!(catalog.due_subscriptions(161)?.len(), 1);
        let changed = catalog.subscriptions[0].clone();
        assert!(
            catalog
                .apply_subscription_page("watch", &changed, 161, page)
                .is_err()
        );
        catalog.subscriptions[0].enabled = false;
        assert!(catalog.due_subscriptions(1000)?.is_empty());
        assert!(
            catalog
                .apply_subscription_page("watch", &changed, 1000, b"[]")
                .is_err()
        );
        assert_eq!(catalog.proposals.len(), 1);
        Ok(())
    }

    #[test]
    fn subscription_only_considers_fresh_page_and_respects_preexisting_assignment() -> Result<()> {
        let mut catalog = tracker_catalog();
        let mut alternate = catalog.templates[0].clone();
        alternate.id = "other".into();
        catalog.templates.push(alternate);
        catalog.inbox.import(IssueSource::Github, "org/repo",
            br#"[{"number":4,"title":"Assigned","state":"open","labels":[{"name":"Bug"}]},{"number":5,"title":"Absent","state":"open","labels":[{"name":"Bug"}]}]"#)?;
        catalog.assign_issue(IssueSource::Github, "org/repo", "4", "demo", "other")?;
        let expected = catalog.subscriptions[0].clone();
        let count = catalog.apply_subscription_page(
            "watch",
            &expected,
            100,
            br#"[{"number":4,"title":"Fresh assigned","state":"open","labels":[{"name":"Bug"}]}]"#,
        )?;
        assert_eq!((count.imported, count.proposed, count.skipped), (1, 0, 1));
        assert_eq!(catalog.proposals.len(), 1);
        assert!(
            catalog
                .inbox
                .items
                .iter()
                .find(|entry| entry.issue.external_id == "5")
                .context("missing old issue")?
                .assignment
                .is_none()
        );
        assert_eq!(
            catalog
                .inbox
                .items
                .iter()
                .find(|entry| entry.issue.external_id == "4")
                .context("missing refreshed issue")?
                .assignment
                .as_ref()
                .context("missing assignment")?
                .workflow,
            "other"
        );
        Ok(())
    }

    #[test]
    fn subscription_scope_validation_and_round_robin() -> Result<()> {
        let mut catalog = tracker_catalog();
        for n in 1..6 {
            let mut sub = catalog.subscriptions[0].clone();
            sub.id = format!("watch-{n}");
            catalog.subscriptions.push(sub);
        }
        let selected = catalog.claim_due_subscriptions(100, 4)?;
        assert_eq!(
            selected
                .iter()
                .map(|sub| sub.id.as_str())
                .collect::<Vec<_>>(),
            ["watch", "watch-1", "watch-2", "watch-3"]
        );
        let selected = catalog.claim_due_subscriptions(100, 4)?;
        assert_eq!(
            selected
                .iter()
                .map(|sub| sub.id.as_str())
                .collect::<Vec<_>>(),
            ["watch-4", "watch-5", "watch", "watch-1"]
        );
        assert!(catalog.subscription_refreshes.is_empty());
        let mut sub = catalog.subscriptions[0].clone();
        sub.source_project = "org/-bad".into();
        assert!(sub.validate().is_err());
        sub.source_project = "org/..".into();
        assert!(sub.validate().is_err());
        sub.source = IssueSource::Linear;
        sub.source_project = "acme:ENG".into();
        sub.linear_team_key = Some("OTHER".into());
        assert!(sub.validate().is_err());
        sub.linear_team_key = Some("ENG".into());
        sub.validate()?;
        catalog.subscriptions = vec![sub.clone()];
        catalog.templates[0].trigger = Trigger::Issue {
            source: IssueSource::Linear,
        };
        assert!(catalog.apply_subscription_page("watch", &sub, 100,
            br#"[{"identifier":"OTHER-2","title":"Other","state":{"name":"open"},"labels":[{"name":"Bug"}]}]"#).is_err());
        assert!(catalog.subscription_refreshes.is_empty());
        Ok(())
    }

    #[test]
    fn concurrent_edits_do_not_drop_proposals() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("catalog.json");
        catalog().save(&path)?;
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for n in 0..8 {
                let path = &path;
                handles.push(scope.spawn(move || {
                    Catalog::edit(path, |catalog| catalog.propose("audit", event(n * 60)))
                }));
            }
            for handle in handles {
                assert!(handle.join().expect("worker panicked")?);
            }
            Ok::<_, anyhow::Error>(())
        })?;
        assert_eq!(Catalog::load(&path)?.proposals.len(), 8);
        Ok(())
    }
}
