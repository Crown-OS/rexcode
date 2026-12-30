//! Explicit local commands. Proactive triggers materialize proposals; they
//! never start or approve a run. The opt-in worker only starts a linked,
//! already approved run. Issue snapshots are data, not instructions.
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use rexcode_teams::workflow::{IssueSource, WorkflowEvent};
use rexcode_teams::workflow_store::Catalog;
use rexcode_teams::{RunStatus, Team};

const USAGE: &str = "workflow catalog init | catalog show | catalog import FILE\n\
workflow propose WORKFLOW REQUEST_ID | tick UNIX_SECONDS | tick-now | work-once\n\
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
        incoming.proposals.is_empty() && incoming.inbox.items.is_empty(),
        "only reviewed projects, specialists and workflow templates may be imported"
    );
    Catalog::edit(path, |catalog| {
        catalog.projects = incoming.projects;
        catalog.specialists = incoming.specialists;
        catalog.templates = incoming.templates;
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
