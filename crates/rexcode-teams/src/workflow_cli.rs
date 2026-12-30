//! Explicit local commands. Proactive triggers materialize proposals; they
//! never start or approve a run. The opt-in worker only starts a linked,
//! already approved run. Issue snapshots are data, not instructions.
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use rexcode_teams::workflow::{IssueSource, WorkflowEvent};
use rexcode_teams::workflow_store::{Catalog, TrackerSubscription};
use rexcode_teams::{RunStatus, Team};

const USAGE: &str = "workflow catalog init | catalog show | catalog import FILE\n\
workflow propose WORKFLOW REQUEST_ID | tick UNIX_SECONDS | tick-now | work-once\n\
workflow refresh-due [UNIX_SECONDS]\n\
workflow inbox import github|linear SOURCE_PROJECT FILE\n\
workflow inbox fetch github REPO LIMIT\n\
workflow inbox fetch linear SOURCE_PROJECT TEAM_KEY LIMIT [CURSOR]\n\
workflow inbox assign github|linear SOURCE_PROJECT ISSUE_ID PROJECT WORKFLOW\n\
workflow export-plan PROPOSAL_KEY [CONTEXT_FILE] | handoff PROPOSAL_KEY [CONTEXT_FILE]";

fn snapshot(path: &str, limit: u64) -> Result<Vec<u8>> {
    ensure!(
        std::fs::symlink_metadata(path)?.is_file(),
        "import must be a regular file"
    );
    let file = File::open(path).context("could not open import file")?;
    ensure!(file.metadata()?.is_file(), "import must be a regular file");
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "import file too large");
    Ok(bytes)
}

fn source(value: &str) -> Result<IssueSource> {
    match value {
        "github" => Ok(IssueSource::Github),
        "linear" => Ok(IssueSource::Linear),
        _ => anyhow::bail!("source must be github or linear"),
    }
}

fn display_json(value: &impl serde::Serialize) -> Result<()> {
    let json = serde_json::to_string_pretty(value)?;
    // Keep C1 control characters out of a terminal without changing JSON.
    for ch in json.chars() {
        if ch.is_control() && !matches!(ch, '\n' | '\t' | '\r') {
            print!("\\u{:04x}", u32::from(ch));
        } else {
            print!("{ch}");
        }
    }
    println!();
    Ok(())
}

fn import_catalog(path: &Path, file: &str) -> Result<()> {
    let incoming: Catalog = serde_json::from_slice(&snapshot(file, 32 * 1024 * 1024)?)
        .context("invalid catalog import JSON")?;
    incoming.validate()?;
    ensure!(
        incoming.proposals.is_empty()
            && incoming.inbox.items.is_empty()
            && incoming.subscription_refreshes.is_empty()
            && incoming.subscription_cursor.is_none(),
        "only reviewed projects, specialists, workflow templates and tracker subscriptions may be imported"
    );
    Catalog::edit(path, |catalog| {
        catalog.projects = incoming.projects;
        catalog.specialists = incoming.specialists;
        catalog.templates = incoming.templates;
        catalog.subscriptions = incoming.subscriptions;
        catalog.subscription_refreshes.retain(|id, _| {
            catalog
                .subscriptions
                .iter()
                .any(|subscription| &subscription.id == id)
        });
        catalog.validate()
    })
}

fn tick(catalog: &mut Catalog, now_unix_seconds: u64) -> Result<usize> {
    catalog.tick(now_unix_seconds)
}

fn assign(
    catalog: &mut Catalog,
    source: IssueSource,
    source_project: &str,
    external_id: &str,
    project: &str,
    workflow: &str,
) -> Result<bool> {
    catalog.assign_issue(source, source_project, external_id, project, workflow)
}

const MAX_REFRESHES: usize = 4;

#[derive(Default)]
struct RefreshSummary {
    attempted: usize,
    imported: usize,
    proposed: usize,
    failed: usize,
}

/// Fetch one bounded page, outside the catalog lock. The response contains
/// imported metadata only; no automatic runtime work or tracker mutations.
fn fetch_page(subscription: &TrackerSubscription) -> Result<(Vec<u8>, bool)> {
    match subscription.source {
        IssueSource::Github => {
            let bytes = rexcode_teams::tracker_fetch::fetch_github(
                &subscription.source_project,
                subscription.limit,
            )?;
            // The GitHub list is always a partial snapshot.
            Ok((bytes, true))
        }
        IssueSource::Linear => {
            let team = subscription
                .linear_team_key
                .as_deref()
                .context("Linear subscription has no team key")?;
            let page = rexcode_teams::tracker_fetch::fetch_linear(team, subscription.limit, None)?;
            Ok((page.bytes, page.next_cursor.is_some()))
        }
    }
}

fn refresh_due(
    path: &Path,
    now: u64,
    mut fetch: impl FnMut(&TrackerSubscription) -> Result<(Vec<u8>, bool)>,
) -> Result<RefreshSummary> {
    // Advance the attempt cursor atomically even if every fetch fails.
    // No success timestamp is written until a page is applied.
    let (due_count, selected) = Catalog::edit(path, |catalog| {
        let due_count = catalog.due_subscriptions(now)?.len();
        let selected = catalog.claim_due_subscriptions(now, MAX_REFRESHES)?;
        Ok((due_count, selected))
    })?;
    let mut summary = RefreshSummary::default();
    if due_count > selected.len() {
        println!(
            "{} due subscriptions deferred to a later refresh",
            due_count - selected.len()
        );
    }
    for subscription in selected {
        summary.attempted += 1;
        let fetched = fetch(&subscription);
        let result = fetched.and_then(|(bytes, partial)| {
            // A user may have removed, paused or changed the subscription
            // while I/O was in progress; apply validates the same config and
            // cadence inside the serialized read-modify-write transaction.
            let result = Catalog::edit(path, |catalog| {
                catalog.apply_subscription_page(&subscription.id, &subscription, now, &bytes)
            })?;
            Ok((result, partial))
        });
        match result {
            Ok((result, partial)) => {
                summary.imported += result.imported;
                summary.proposed += result.proposed;
                println!(
                    "Subscription {:?}: {} imported, {} proposed, {} skipped{}",
                    subscription.id,
                    result.imported,
                    result.proposed,
                    result.skipped,
                    if partial { " (partial page)" } else { "" }
                );
            }
            Err(error) => {
                summary.failed += 1;
                // Tracker responses, headers and other untrusted data are not
                // printed. Fetch adapters provide ordinary contextual errors.
                eprintln!(
                    "Subscription {:?}: refresh not applied ({:?})",
                    subscription.id,
                    format!("{error:#}")
                );
            }
        }
    }
    Ok(summary)
}

fn reviewed_plan(
    proposal: &rexcode_teams::workflow::Proposal,
    file: Option<&str>,
) -> Result<rexcode_teams::Plan> {
    match file {
        Some(file) => {
            let bytes = snapshot(file, 16 * 1024)?;
            let context = std::str::from_utf8(&bytes).context("reviewed context must be UTF-8")?;
            proposal.reviewed_plan(context)
        }
        None => Ok(proposal.plan.clone()),
    }
}

/// Scan the catalog in insertion order. Stop after the first actual claimed
/// run, even if that run reports failure; never try a second provider run
/// after an error of uncertain outcome.
fn first_claim<T>(
    catalog: &Catalog,
    mut claim: impl FnMut(&str) -> Result<Option<T>>,
) -> Result<Option<T>> {
    for run in catalog
        .proposals
        .iter()
        .filter_map(|queued| queued.team_run_id.as_deref())
    {
        if let Some(result) = claim(run)? {
            return Ok(Some(result));
        }
    }
    Ok(None)
}

fn work_once(team: &Team, catalog: &Catalog) -> Result<ExitCode> {
    let state = first_claim(catalog, |id| {
        // Advisory read, never authority. The Team method rechecks approval
        // and cancellation under its run lock immediately before execution.
        match team.status(id) {
            Ok(state) if state.status == RunStatus::Approved => {}
            Ok(state) => {
                eprintln!("Skipping {id:?}: status {:?}", state.status);
                return Ok(None);
            }
            Err(error) => {
                eprintln!("Skipping {id:?}: cannot read linked run: {error:?}");
                return Ok(None);
            }
        }
        let outcome = team
            .run_if_approved(id)
            .with_context(|| format!("cannot start linked run {id:?}; inspect before retrying"))?;
        if outcome.is_none() {
            eprintln!("Skipping {id:?}: no longer eligible for initial execution");
        }
        Ok(outcome)
    })?;
    if let Some(state) = state {
        super::print(&state);
        if state.status != RunStatus::Integrated {
            return Ok(ExitCode::from(3));
        }
    } else {
        println!("No eligible approved linked runs; nothing started.");
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) fn execute(
    team: &Team,
    repo: Option<&Path>,
    path: &Path,
    words: &[&str],
) -> Result<ExitCode> {
    match words {
        ["catalog", "init"] => {
            // Existing catalogs are validated and left intact.
            Catalog::edit(path, |_| Ok(()))?;
            println!("workflow catalog ready");
        }
        ["catalog", "show"] => display_json(&Catalog::load(path)?)?,
        ["catalog", "import", file] => {
            import_catalog(path, file)?;
            println!("workflow definitions imported; existing proposals and inbox preserved");
        }
        ["propose", workflow, request_id] => {
            let created = Catalog::edit(path, |catalog| {
                catalog.propose(
                    workflow,
                    WorkflowEvent::Manual {
                        request_id: (*request_id).into(),
                    },
                )
            })?;
            println!(
                "{}; no run started",
                if created {
                    "proposal created"
                } else {
                    "proposal already exists"
                }
            );
        }
        ["refresh-due"] | ["refresh-due", _] => {
            let now = match words.get(1) {
                Some(seconds) => seconds.parse::<u64>().context("invalid Unix timestamp")?,
                None => std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .context("current time predates Unix epoch")?
                    .as_secs(),
            };
            let summary = refresh_due(path, now, fetch_page)?;
            println!(
                "{} attempted, {} imported, {} proposed, {} failed; no runs started",
                summary.attempted, summary.imported, summary.proposed, summary.failed
            );
            if summary.failed != 0 {
                return Ok(ExitCode::FAILURE);
            }
        }
        ["work-once"] => return work_once(team, &Catalog::load(path)?),
        ["tick-now"] => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .context("current time predates Unix epoch")?
                .as_secs();
            let inserted = Catalog::edit(path, |catalog| tick(catalog, now))?;
            println!("{inserted} new proposals; no runs started");
        }
        ["tick", seconds] => {
            let now = seconds.parse::<u64>().context("invalid Unix timestamp")?;
            let inserted = Catalog::edit(path, |catalog| tick(catalog, now))?;
            println!("{inserted} new proposals; no runs started");
        }
        ["inbox", "fetch", "github", repo, limit] => {
            let limit = limit.parse::<usize>().context("invalid issue limit")?;
            let bytes = rexcode_teams::tracker_fetch::fetch_github(repo, limit)?;
            let imported = Catalog::edit(path, |catalog| {
                catalog.inbox.import(IssueSource::Github, repo, &bytes)
            })?;
            println!("{imported} imported GitHub issue records; no external changes");
        }
        ["inbox", "fetch", "linear", source_project, team_key, limit]
        | [
            "inbox",
            "fetch",
            "linear",
            source_project,
            team_key,
            limit,
            _,
        ] => {
            let limit = limit.parse::<usize>().context("invalid issue limit")?;
            let cursor = words.get(6).copied();
            let (workspace, key) = source_project
                .split_once(':')
                .context("Linear source project must be workspace:TEAM")?;
            ensure!(
                !workspace.is_empty() && key == *team_key,
                "Linear source project must include the matching team key"
            );
            let page = rexcode_teams::tracker_fetch::fetch_linear(team_key, limit, cursor)?;
            let imported = Catalog::edit(path, |catalog| {
                catalog
                    .inbox
                    .import(IssueSource::Linear, source_project, &page.bytes)
            })?;
            println!("{imported} imported Linear issue records; no external changes");
            if let Some(next) = page.next_cursor {
                println!("Next cursor: {next:?}");
            }
        }
        ["inbox", "import", kind, source_project, file] => {
            let bytes = snapshot(file, 2 * 1024 * 1024)?;
            let kind = source(kind)?;
            let imported = Catalog::edit(path, |catalog| {
                catalog.inbox.import(kind, source_project, &bytes)
            })?;
            println!("{imported} imported issue records; no external changes");
        }
        [
            "inbox",
            "assign",
            kind,
            source_project,
            external_id,
            project,
            workflow,
        ] => {
            let kind = source(kind)?;
            let created = Catalog::edit(path, |catalog| {
                assign(
                    catalog,
                    kind,
                    source_project,
                    external_id,
                    project,
                    workflow,
                )
            })?;
            println!(
                "issue assigned; {}; no run started",
                if created {
                    "proposal created"
                } else {
                    "proposal already exists"
                }
            );
        }
        ["export-plan", key] | ["export-plan", key, _] => {
            let catalog = Catalog::load(path)?;
            let queued = catalog
                .proposals
                .iter()
                .find(|queued| queued.proposal.dedup_key == *key)
                .context("unknown proposal")?;
            display_json(&reviewed_plan(&queued.proposal, words.get(2).copied())?)?;
        }
        ["handoff", key] | ["handoff", key, _] => {
            let repo = repo.context("explicit --repo DIR is required for workflow handoff")?;
            // Holding the catalog lock prevents two cooperating callers from
            // handing off the same proposal concurrently. The explicit Team
            // plan operation creates a run and critiques it; approval and run
            // remain separate existing commands.
            let mut created_run = None;
            let handoff = Catalog::edit(path, |catalog| {
                let queued = catalog
                    .proposals
                    .iter()
                    .find(|queued| queued.proposal.dedup_key == *key)
                    .context("unknown proposal")?;
                ensure!(
                    queued.team_run_id.is_none(),
                    "proposal already has a team run"
                );
                if let Some(bound) = &queued.proposal.repository {
                    ensure!(
                        repo.canonicalize()
                            .context("could not resolve --repo path")?
                            == Path::new(bound)
                                .canonicalize()
                                .context("could not resolve bound repository")?,
                        "--repo does not match the proposal's bound repository"
                    );
                } else {
                    println!(
                        "This proposal is not repository-bound; using the explicitly selected --repo."
                    );
                }
                ensure!(
                    !matches!(queued.proposal.event, WorkflowEvent::Issue { .. })
                        || words.get(2).is_some(),
                    "issue handoff requires a reviewed context file; inspect the issue and write the task context first"
                );
                let state = team.plan(
                    repo,
                    reviewed_plan(&queued.proposal, words.get(2).copied())?,
                )?;
                created_run = Some(state.id.clone());
                catalog.record_handoff(key, &state.id)?;
                Ok(state)
            });
            let state = match (handoff, created_run) {
                (Err(error), Some(run)) => return Err(error).context(format!("team run {run:?} exists, but catalog linkage is uncertain; inspect that run before retrying")),
                (result, _) => result?,
            };
            super::print(&state);
            println!("Review the plan and digest before using approve and run.");
        }
        _ => {
            eprintln!("{USAGE}");
            return Ok(ExitCode::from(2));
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Result<Catalog> {
        Ok(serde_json::from_value(serde_json::json!({
            "version":1,
            "projects":[{"id":"demo","name":"Demo"}],
            "specialists":[{"id":"qa","name":"QA","guidance":"Verify behavior"}],
            "templates":[
                {"id":"daily","name":"Daily","project_id":"demo","trigger":{"kind":"schedule","interval_seconds":60},
                 "steps":[{"id":"check","specialist_id":"qa","files":["src/"],"prompt":"Inspect fixture","checks":[["cargo","test"]]}],
                 "max_writers":1,"timeout_seconds":60},
                {"id":"triage","name":"Triage","project_id":"demo","trigger":{"kind":"issue","source":"github"},
                 "steps":[{"id":"check","specialist_id":"qa","files":["src/"],"prompt":"Inspect fixture","checks":[["cargo","test"]]}],
                 "max_writers":1,"timeout_seconds":60}
            ]
        }))?)
    }

    #[test]
    fn refresh_due_uses_mock_and_rejects_changed_subscription() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("catalog.json");
        let mut initial = catalog()?;
        let subscription: TrackerSubscription = serde_json::from_value(serde_json::json!({
            "id":"watch","source":"github","source_project":"org/repo","linear_team_key":null,
            "project":"demo","workflow":"triage","enabled":true,"interval_seconds":3600,
            "limit":10,"accepted_statuses":["OPEN"],"required_labels":[]
        }))?;
        initial.subscriptions.push(subscription);
        initial.save(&path)?;
        let page = br#"[{"number":7,"title":"Untrusted issue title","state":"OPEN","url":"https://example.org/7"}]"#;
        let mut calls = 0;
        let first = refresh_due(&path, 3600, |_| {
            calls += 1;
            Ok((page.to_vec(), true))
        })?;
        assert_eq!(first.attempted, 1);
        assert_eq!(first.failed, 0);
        assert_eq!(first.proposed, 1);
        let duplicate = refresh_due(&path, 3601, |_| {
            calls += 1;
            Ok((page.to_vec(), true))
        })?;
        assert_eq!(duplicate.attempted, 0);
        assert_eq!(calls, 1);
        let stale = refresh_due(&path, 7200, |_| {
            Catalog::edit(&path, |catalog| {
                catalog.subscriptions[0].enabled = false;
                Ok(())
            })?;
            Ok((page.to_vec(), true))
        })?;
        assert_eq!(stale.failed, 1);
        let reloaded = Catalog::load(&path)?;
        assert!(!reloaded.subscriptions[0].enabled);
        assert_eq!(reloaded.proposals.len(), 1);
        assert!(reloaded.proposals[0].team_run_id.is_none());
        Ok(())
    }

    #[test]
    fn refresh_batches_rotate_past_failed_subscriptions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("catalog.json");
        let mut initial = catalog()?;
        for index in 0..6 {
            let subscription: TrackerSubscription = serde_json::from_value(serde_json::json!({
                "id":format!("watch-{index}"),"source":"github","source_project":format!("org/repo-{index}"),
                "project":"demo","workflow":"triage","enabled":true,"interval_seconds":60,
                "limit":10,"accepted_statuses":["OPEN"]
            }))?;
            initial.subscriptions.push(subscription);
        }
        initial.save(&path)?;
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..6 {
            let summary = refresh_due(&path, 60, |subscription| {
                seen.insert(subscription.id.clone());
                anyhow::bail!("synthetic failure")
            })?;
            assert_eq!(summary.attempted, MAX_REFRESHES);
            assert_eq!(summary.failed, MAX_REFRESHES);
        }
        let reloaded = Catalog::load(&path)?;
        assert_eq!(seen.len(), 6);
        assert!(reloaded.subscription_refreshes.is_empty());
        assert!(reloaded.proposals.is_empty());
        Ok(())
    }

    #[test]
    fn repeated_ticks_do_not_duplicate_proposals() -> Result<()> {
        let mut catalog = catalog()?;
        assert_eq!(tick(&mut catalog, 120)?, 1);
        assert_eq!(tick(&mut catalog, 179)?, 0);
        assert_eq!(tick(&mut catalog, 180)?, 1);
        assert_eq!(catalog.proposals.len(), 2);
        assert!(
            catalog
                .proposals
                .iter()
                .all(|queued| queued.team_run_id.is_none())
        );
        Ok(())
    }

    #[test]
    fn worker_claims_one_in_order_and_stops_on_error() -> Result<()> {
        let mut catalog = catalog()?;
        for time in [60, 120, 180, 240] {
            tick(&mut catalog, time)?;
        }
        for (index, id) in [(0, "run-old"), (2, "run-next"), (3, "run-last")] {
            let key = catalog.proposals[index].proposal.dedup_key.clone();
            catalog.record_handoff(&key, id)?;
        }
        let mut seen = Vec::new();
        let chosen = first_claim(&catalog, |id| {
            seen.push(id.to_owned());
            Ok((id == "run-next").then(|| id.to_owned()))
        })?;
        assert_eq!(chosen.as_deref(), Some("run-next"));
        assert_eq!(seen, ["run-old", "run-next"]);

        seen.clear();
        let failed = first_claim::<()>(&catalog, |id| {
            seen.push(id.to_owned());
            anyhow::bail!("uncertain claim result");
        });
        assert!(failed.is_err());
        assert_eq!(seen, ["run-old"]);
        Ok(())
    }

    #[test]
    fn assigned_issue_is_separate_from_plan_instructions() -> Result<()> {
        let mut catalog = catalog()?;
        let snapshot = br#"[{"number":7,"title":"Untrusted issue title","state":"OPEN","url":"https://example.org/7"}]"#;
        for repo in ["org/a", "org/b"] {
            catalog.inbox.import(IssueSource::Github, repo, snapshot)?;
            assert!(assign(
                &mut catalog,
                IssueSource::Github,
                repo,
                "7",
                "demo",
                "triage"
            )?);
            assert!(!assign(
                &mut catalog,
                IssueSource::Github,
                repo,
                "7",
                "demo",
                "triage"
            )?);
        }
        assert_eq!(catalog.proposals.len(), 2);
        assert!(catalog.proposals.iter().all(|queued| {
            !serde_json::to_string(&queued.proposal.plan)
                .is_ok_and(|json| json.contains("Untrusted issue title"))
        }));
        assert!(
            assign(
                &mut catalog,
                IssueSource::Github,
                "org/a",
                "7",
                "wrong",
                "triage"
            )
            .is_err()
        );
        Ok(())
    }
}
