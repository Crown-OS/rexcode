//! End to end runs against real Git with scripted agents.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use rexcode_teams::{Config, Plan, RunStatus, State, Task, TaskStatus, Team};
use tempfile::TempDir;

const CLAUDE: &str = r#"
dir=$1
prompt=$(cat)
id=$(printf '%s\n' "$prompt" | sed -n 's/^Task id: //p' | head -n 1)
echo "$id" >> "$dir/invocations"
. "$dir/$id.sh"
printf '{"type":"result","subtype":"success","is_error":false,"result":"done"}'
"#;

const CODEX: &str = r#"
dir=$1
out=
while [ $# -gt 0 ]; do
  if [ "$1" = --output-last-message ]; then out=$2; fi
  shift
done
prompt=$(cat)
label=$(printf '%s\n' "$prompt" | sed -n 's/^Review: //p' | head -n 1)
revision=$(printf '%s\n' "$prompt" | sed -n 's/^Revision: //p' | head -n 1)
if [ -f "$dir/stale-$label" ]; then revision=0000000; fi
findings='[]'
if [ -f "$dir/findings-$label" ]; then findings=$(cat "$dir/findings-$label"); fi
printf '{"revision":"%s","findings":%s}' "$revision" "$findings" > "$out"
"#;

const SERIOUS: &str =
    r#"[{"severity":"high","file":"a.txt","reproduction":"read it","impact":"wrong"}]"#;

struct Fixture {
    root: TempDir,
    team: Team,
}

impl Fixture {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        let agents = root.path().join("agents");
        fs::create_dir(&repo)?;
        fs::create_dir(&agents)?;
        fs::write(agents.join("claude.sh"), CLAUDE)?;
        fs::write(agents.join("codex.sh"), CODEX)?;
        git(&repo, &["init", "--quiet", "--initial-branch=main"])?;
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "test@example.invalid"),
        ] {
            git(&repo, &["config", key, value])?;
        }
        fs::write(repo.join("README"), "base\n")?;
        git(&repo, &["add", "README"])?;
        git(&repo, &["commit", "--quiet", "-m", "chore: base"])?;
        let command = |script: &str| {
            vec![
                "sh".into(),
                agents.join(script).into_os_string(),
                agents.clone().into_os_string(),
            ]
        };
        let team = Team::new(Config {
            state_dir: root.path().join("state"),
            claude: command("claude.sh"),
            codex: command("codex.sh"),
        });
        Ok(Self { root, team })
    }

    fn repo(&self) -> PathBuf {
        self.root.path().join("repo")
    }

    fn agent(&self, name: &str) -> PathBuf {
        self.root.path().join("agents").join(name)
    }

    fn script(&self, id: &str, body: &str) -> Result<()> {
        Ok(fs::write(self.agent(&format!("{id}.sh")), body)?)
    }

    fn head(&self) -> Result<String> {
        git(&self.repo(), &["rev-parse", "main"])
    }

    fn approved(&self, plan: Plan) -> Result<State> {
        let state = self.team.plan(&self.repo(), plan)?;
        self.team.approve(&state.id, &state.digest)
    }

    fn invocations(&self) -> Result<usize> {
        Ok(fs::read_to_string(self.agent("invocations"))?
            .lines()
            .count())
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").current_dir(dir).args(args).output()?;
    ensure!(
        output.status.success(),
        "git: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn task(id: &str, check: &[&str]) -> Task {
    Task {
        id: id.into(),
        files: vec![format!("{id}.txt")],
        depends_on: Vec::new(),
        prompt: format!("write {id}"),
        checks: vec![check.iter().map(|s| (*s).into()).collect()],
        commit: Some(format!("feat({id}): add file")),
    }
}

fn plan(tasks: Vec<Task>) -> Plan {
    Plan {
        goal: "write files".into(),
        target: Some("main".into()),
        max_writers: 2,
        timeout_seconds: 60,
        checks: Vec::new(),
        tasks,
    }
}

fn single(fixture: &Fixture) -> Result<State> {
    fixture.script("a", "echo a > a.txt")?;
    fixture.approved(plan(vec![task("a", &["test", "-f", "a.txt"])]))
}

#[test]
fn parallel_writers_integrate_with_dco_signoff() -> Result<()> {
    let fixture = Fixture::new()?;
    // Each writer waits for the other, so this passes only if both run at once.
    for (id, other) in [("a", "b"), ("b", "a")] {
        fixture.script(
            id,
            &format!(
                "touch \"$dir/up-{id}\"; n=0\n\
                 while [ ! -f \"$dir/up-{other}\" ]; do n=$((n+1)); [ $n -lt 200 ] || exit 1; sleep 0.05; done\n\
                 echo {id} > {id}.txt"
            ),
        )?;
    }
    let mut plan = plan(vec![
        task("a", &["test", "-f", "a.txt"]),
        task("b", &["test", "-f", "b.txt"]),
    ]);
    plan.checks = vec![vec!["test".into(), "-f".into(), "README".into()]];
    let run = fixture.approved(plan)?;
    let state = fixture.team.run(&run.id)?;
    assert_eq!(state.status, RunStatus::Integrated, "{state:?}");
    assert_eq!(fs::read_to_string(fixture.repo().join("a.txt"))?, "a\n");
    assert_eq!(fs::read_to_string(fixture.repo().join("b.txt"))?, "b\n");
    let commits = git(
        &fixture.repo(),
        &["rev-list", &format!("{}..main", run.base)],
    )?;
    assert_eq!(commits.lines().count(), 2);
    for commit in commits.lines() {
        assert!(
            git(&fixture.repo(), &["cat-file", "commit", commit])?
                .contains("Signed-off-by: Test <test@example.invalid>")
        );
    }
    Ok(())
}

#[test]
fn dependents_see_their_dependencies() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.script("a", "echo a > a.txt")?;
    fixture.script("b", "cat a.txt > b.txt")?;
    let mut second = task("b", &["test", "-f", "a.txt"]);
    second.depends_on = vec!["a".into()];
    let run = fixture.approved(plan(vec![second, task("a", &["true"])]))?;
    let state = fixture.team.run(&run.id)?;
    assert_eq!(state.status, RunStatus::Integrated, "{state:?}");
    assert_eq!(fs::read_to_string(fixture.repo().join("b.txt"))?, "a\n");
    Ok(())
}

#[test]
fn failed_combined_check_leaves_target_and_can_resume() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.script("a", "echo a > a.txt")?;
    let flag = fixture.agent("allow");
    let mut plan = plan(vec![task("a", &["true"])]);
    plan.checks = vec![vec![
        "test".into(),
        "-f".into(),
        flag.to_str().context("path")?.into(),
    ]];
    let run = fixture.approved(plan)?;
    let state = fixture.team.run(&run.id)?;
    assert_eq!(state.status, RunStatus::Failed, "{state:?}");
    assert_eq!(fixture.head()?, run.base);
    assert!(!fixture.repo().join("a.txt").exists());

    fs::write(flag, "")?;
    let state = fixture.team.run(&run.id)?;
    assert_eq!(state.status, RunStatus::Integrated, "{state:?}");
    assert_eq!(fixture.invocations()?, 1);
    Ok(())
}

#[test]
fn failed_task_check_leaves_target() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.script("a", "echo a > a.txt")?;
    let run = fixture.approved(plan(vec![task("a", &["false"])]))?;
    let state = fixture.team.run(&run.id)?;
    assert_eq!(state.status, RunStatus::Failed);
    assert_eq!(state.tasks["a"].status, TaskStatus::Failed);
    assert!(state.tasks["a"].revision.is_none());
    assert_eq!(fixture.head()?, run.base);
    Ok(())
}

#[test]
fn writes_outside_ownership_fail() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.script("a", "echo a > a.txt; echo x > other.txt")?;
    let run = fixture.approved(plan(vec![task("a", &["true"])]))?;
    let state = fixture.team.run(&run.id)?;
    assert_eq!(state.status, RunStatus::Failed);
    let error = state.tasks["a"].error.clone().unwrap_or_default();
    assert!(error.contains("other.txt"), "{error}");
    assert_eq!(fixture.head()?, run.base);
    Ok(())
}

#[test]
fn critique_of_another_revision_fails_closed() -> Result<()> {
    let fixture = Fixture::new()?;
    let run = single(&fixture)?;
    fs::write(fixture.agent("stale-integration"), "")?;
    let state = fixture.team.run(&run.id)?;
    assert_eq!(state.status, RunStatus::Failed, "{state:?}");
    assert_eq!(fixture.head()?, run.base);
    Ok(())
}

#[test]
fn serious_findings_wait_for_a_person() -> Result<()> {
    let fixture = Fixture::new()?;
    let run = single(&fixture)?;
    fs::write(fixture.agent("findings-task-a"), SERIOUS)?;
    let state = fixture.team.run(&run.id)?;
    assert_eq!(state.status, RunStatus::Paused, "{state:?}");
    assert_eq!(fixture.head()?, run.base);
    assert!(fixture.team.accept(&run.id, &run.base).is_err());

    let revision = state.tasks["a"].revision.clone().context("revision")?;
    fixture.team.accept(&run.id, &revision)?;
    let state = fixture.team.run(&run.id)?;
    assert_eq!(state.status, RunStatus::Integrated, "{state:?}");
    assert_eq!(fixture.invocations()?, 1);
    Ok(())
}

#[test]
fn approval_is_required_and_bound_to_the_base() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.script("a", "echo a > a.txt")?;
    let run = fixture
        .team
        .plan(&fixture.repo(), plan(vec![task("a", &["true"])]))?;
    assert!(fixture.team.run(&run.id).is_err());
    assert!(fixture.team.approve(&run.id, "wrong").is_err());
    fixture.team.approve(&run.id, &run.digest)?;
    git(
        &fixture.repo(),
        &["commit", "--quiet", "--allow-empty", "-m", "chore: move"],
    )?;
    assert!(fixture.team.run(&run.id).is_err());
    assert!(!fixture.agent("invocations").exists());
    Ok(())
}

#[test]
fn dirty_target_is_not_advanced() -> Result<()> {
    let fixture = Fixture::new()?;
    let run = single(&fixture)?;
    fs::write(fixture.repo().join("README"), "local edit\n")?;
    let state = fixture.team.run(&run.id)?;
    assert_eq!(state.status, RunStatus::Failed, "{state:?}");
    assert_eq!(fixture.head()?, run.base);
    assert_eq!(
        fs::read_to_string(fixture.repo().join("README"))?,
        "local edit\n"
    );
    Ok(())
}

#[test]
fn cancel_stops_an_active_writer() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.script("a", "touch \"$dir/started\"; sleep 30; echo a > a.txt")?;
    let run = fixture.approved(plan(vec![task("a", &["true"])]))?;
    let started = Instant::now();
    let state = thread::scope(|scope| -> Result<State> {
        let worker = scope.spawn(|| fixture.team.run(&run.id));
        while !fixture.agent("started").exists() && started.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(20));
        }
        fixture.team.cancel(&run.id)?;
        worker.join().ok().context("run panicked")?
    })?;
    assert_eq!(state.status, RunStatus::Cancelled, "{state:?}");
    assert!(started.elapsed() < Duration::from_secs(25));
    assert_eq!(fixture.head()?, run.base);

    fixture.script("a", "echo a > a.txt")?;
    let state = fixture.team.run(&run.id)?;
    assert_eq!(state.status, RunStatus::Integrated, "{state:?}");
    Ok(())
}

#[test]
fn ignored_target_content_survives() -> Result<()> {
    let fixture = Fixture::new()?;
    let run = single(&fixture)?;
    // Only the target checkout should ignore this file.
    fs::write(fixture.repo().join(".git/info/exclude"), "a.txt\n")?;
    fixture.script("a", "echo a > a.txt; git add -f a.txt")?;
    let file = fixture.repo().join("a.txt");
    fs::write(&file, "local")?;
    let state = fixture.team.run(&run.id)?;
    assert_eq!(state.status, RunStatus::Failed);
    assert_eq!(fixture.head()?, run.base);
    assert_eq!(fs::read_to_string(file)?, "local");
    Ok(())
}

#[test]
fn paused_integration_keeps_local_edits() -> Result<()> {
    let fixture = Fixture::new()?;
    let run = single(&fixture)?;
    fs::write(fixture.agent("findings-integration"), SERIOUS)?;
    let state = fixture.team.run(&run.id)?;
    let integration = state.integration.context("missing integration")?;
    let path = integration.worktree.join("README");
    fs::write(&path, "local")?;
    fixture.team.accept(&run.id, &integration.revision)?;
    assert_eq!(fixture.team.run(&run.id)?.status, RunStatus::Integrated);
    assert_eq!(fs::read_to_string(path)?, "local");
    Ok(())
}

#[test]
fn runaway_diagnostics_stop_the_job() -> Result<()> {
    let fixture = Fixture::new()?;
    let run = single(&fixture)?;
    fixture.script("a", "head -c 20000000 /dev/zero >&2; echo a > a.txt")?;
    assert_eq!(fixture.team.run(&run.id)?.status, RunStatus::Failed);
    assert_eq!(fixture.head()?, run.base);
    Ok(())
}

#[test]
fn worker_dispatches_only_once_after_explicit_approval() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.script("a", "echo a > a.txt")?;
    let run = fixture
        .team
        .plan(&fixture.repo(), plan(vec![task("a", &["true"])]))?;
    assert!(fixture.team.run_if_approved(&run.id)?.is_none());
    assert!(!fixture.agent("invocations").exists());
    fixture.team.approve(&run.id, &run.digest)?;
    let result = fixture
        .team
        .run_if_approved(&run.id)?
        .context("approved worker did not start")?;
    assert_eq!(result.status, RunStatus::Integrated);
    assert!(fixture.team.run_if_approved(&run.id)?.is_none());
    assert_eq!(fixture.invocations()?, 1);
    Ok(())
}

#[test]
fn worker_does_not_clear_cancel_marker_even_if_state_is_approved() -> Result<()> {
    let fixture = Fixture::new()?;
    let run = single(&fixture)?;
    let marker = fixture
        .root
        .path()
        .join("state")
        .join(&run.id)
        .join("cancel");
    // A cancellation request can arrive before the state transition becomes durable.
    fs::write(&marker, "")?;
    assert_eq!(fixture.team.status(&run.id)?.status, RunStatus::Approved);
    assert!(fixture.team.run_if_approved(&run.id)?.is_none());
    assert!(marker.exists());
    assert!(!fixture.agent("invocations").exists());
    fixture.team.cancel(&run.id)?;
    assert_eq!(fixture.team.status(&run.id)?.status, RunStatus::Cancelled);
    assert!(fixture.team.run_if_approved(&run.id)?.is_none());
    assert!(marker.exists());
    assert!(!fixture.agent("invocations").exists());
    Ok(())
}

#[test]
fn worker_never_resumes_paused_or_failed_runs() -> Result<()> {
    let paused = Fixture::new()?;
    let run = single(&paused)?;
    fs::write(paused.agent("findings-task-a"), SERIOUS)?;
    let state = paused
        .team
        .run_if_approved(&run.id)?
        .context("no dispatch")?;
    assert_eq!(state.status, RunStatus::Paused);
    assert!(paused.team.run_if_approved(&run.id)?.is_none());
    let revision = state.tasks["a"].revision.clone().context("revision")?;
    paused.team.accept(&run.id, &revision)?;
    // Accepting a review is not a new plan approval; only manual resume works.
    assert!(paused.team.run_if_approved(&run.id)?.is_none());
    assert_eq!(paused.invocations()?, 1);
    assert_eq!(paused.team.run(&run.id)?.status, RunStatus::Integrated);

    let failed = Fixture::new()?;
    failed.script("a", "echo a > a.txt")?;
    let run = failed.approved(plan(vec![task("a", &["false"])]))?;
    let state = failed
        .team
        .run_if_approved(&run.id)?
        .context("no dispatch")?;
    assert_eq!(state.status, RunStatus::Failed);
    assert!(failed.team.run_if_approved(&run.id)?.is_none());
    assert_eq!(failed.invocations()?, 1);
    Ok(())
}

#[test]
fn worker_reloads_under_lock_and_checks_approved_base() -> Result<()> {
    let fixture = Fixture::new()?;
    let run = single(&fixture)?;
    let lock_path = fixture.root.path().join("state").join(&run.id).join("lock");
    let lock = fs::OpenOptions::new().append(true).open(lock_path)?;
    lock.try_lock()?;
    assert!(fixture.team.run_if_approved(&run.id).is_err());
    assert!(!fixture.agent("invocations").exists());
    lock.unlock()?;
    git(
        &fixture.repo(),
        &["commit", "--quiet", "--allow-empty", "-m", "chore: move"],
    )?;
    assert!(fixture.team.run_if_approved(&run.id).is_err());
    assert!(!fixture.agent("invocations").exists());
    Ok(())
}
