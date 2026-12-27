//! Saturates the writer and critic limits with real Git worktrees and scripted
//! agents.
//!
//! Each agent appends a start and an end line to one event log. The first six
//! writers, and the first three task critics, wait for one another and then stay
//! alive for a settling period. A limit that is too low therefore fails the run,
//! and a limit that is too high shows up as an excess peak in the log.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use rexcode_teams::{Config, Plan, RunStatus, Task, TaskStatus, Team};

const WRITERS: usize = 6;
const CRITICS: usize = 3;
/// Twice the writer limit, so freed slots must be refilled.
const TASKS: usize = 2 * WRITERS;
/// A hang guard well above the expected time, which includes two settling periods.
const RUN_LIMIT: Duration = Duration::from_secs(120);

/// `gather KIND ID SIZE` returns once SIZE agents of a kind have been alive
/// together. It gives up after about 30 seconds. Later agents pass straight on.
const LIBRARY: &str = r#"
gather() {
  : > "$dir/$1.arrived/$2"
  [ -e "$dir/$1.open" ] && return 0
  if [ "$(ls "$dir/$1.arrived" | wc -l)" -ge "$3" ]; then
    sleep 1
    : > "$dir/$1.open"
  fi
  n=0
  while [ ! -e "$dir/$1.open" ]; do
    n=$((n+1))
    [ "$n" -lt 600 ] || { echo "only part of the $1 group arrived" >&2; exit 1; }
    sleep 0.05
  done
}
"#;

const CLAUDE: &str = r#"
set -e
dir=$1
. "$dir/library.sh"
prompt=$(cat)
id=$(printf '%s\n' "$prompt" | sed -n 's/^Task id: //p' | head -n 1)
echo "+ writer $id" >> "$dir/events"
for other in ./*.txt; do
  [ ! -e "$other" ] || { echo "writer can see $other" >&2; exit 1; }
done
echo "$id" > "$id.txt"
gather writer "$id" 6
echo "- writer $id" >> "$dir/events"
printf '{"type":"result","subtype":"success","is_error":false,"result":"done"}'
"#;

const CODEX: &str = r#"
set -e
dir=$1
. "$dir/library.sh"
out=
while [ $# -gt 0 ]; do
  if [ "$1" = --output-last-message ]; then out=$2; fi
  shift
done
prompt=$(cat)
label=$(printf '%s\n' "$prompt" | sed -n 's/^Review: //p' | head -n 1)
revision=$(printf '%s\n' "$prompt" | sed -n 's/^Revision: //p' | head -n 1)
echo "+ critic $label" >> "$dir/events"
[ "$(git rev-parse HEAD)" = "$revision" ]
case $label in
  task-*) gather critic "$label" 3 ;;
esac
printf '{"revision":"%s","findings":[]}' "$revision" > "$out"
echo "- critic $label" >> "$dir/events"
"#;

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").current_dir(dir).args(args).output()?;
    ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

#[derive(Debug, Default)]
struct Usage {
    starts: usize,
    active: usize,
    peak: usize,
}

impl Usage {
    fn record(&mut self, sign: &str) -> Result<()> {
        if sign == "+" {
            self.starts += 1;
            self.active += 1;
            self.peak = self.peak.max(self.active);
        } else {
            self.active = self.active.checked_sub(1).context("end without start")?;
        }
        Ok(())
    }
}

#[test]
fn six_writers_and_three_critics_saturate_without_exceeding_limits() -> Result<()> {
    let root = tempfile::tempdir()?;
    let repo = root.path().join("repo");
    let agents = root.path().join("agents");
    fs::create_dir(&repo)?;
    fs::create_dir(&agents)?;
    fs::create_dir(agents.join("writer.arrived"))?;
    fs::create_dir(agents.join("critic.arrived"))?;
    fs::write(agents.join("library.sh"), LIBRARY)?;
    fs::write(agents.join("claude.sh"), CLAUDE)?;
    fs::write(agents.join("codex.sh"), CODEX)?;

    git(&repo, &["init", "--quiet", "--initial-branch=main"])?;
    git(&repo, &["config", "user.name", "Test"])?;
    git(&repo, &["config", "user.email", "test@example.invalid"])?;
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

    let ids: Vec<String> = (0..TASKS).map(|n| format!("w{n:02}")).collect();
    let plan = Plan {
        goal: "write files concurrently".into(),
        target: Some("main".into()),
        max_writers: WRITERS,
        timeout_seconds: 60,
        checks: Vec::new(),
        tasks: ids
            .iter()
            .map(|id| Task {
                id: id.clone(),
                files: vec![format!("{id}.txt")],
                depends_on: Vec::new(),
                prompt: format!("write {id}"),
                checks: vec![vec!["test".into(), "-f".into(), format!("{id}.txt")]],
                commit: Some(format!("feat({id}): add file")),
            })
            .collect(),
    };
    let planned = team.plan(&repo, plan)?;
    team.approve(&planned.id, &planned.digest)?;

    let started = Instant::now();
    let state = team.run(&planned.id)?;
    let elapsed = started.elapsed();
    assert_eq!(state.status, RunStatus::Integrated, "{state:?}");
    assert!(elapsed < RUN_LIMIT, "run took {elapsed:?}");

    let events = fs::read_to_string(agents.join("events"))?;
    let mut writers = Usage::default();
    let mut critics = Usage::default();
    let mut writers_before_first_task_review = None;
    for line in events.lines() {
        let mut fields = line.split(' ');
        let (Some(sign), Some(kind), Some(name)) = (fields.next(), fields.next(), fields.next())
        else {
            anyhow::bail!("malformed event {line:?}");
        };
        if kind == "writer" {
            writers.record(sign)?;
        } else {
            critics.record(sign)?;
            if sign == "-" && name.starts_with("task-") {
                writers_before_first_task_review.get_or_insert(writers.starts);
            }
        }
    }
    assert_eq!(writers.peak, WRITERS, "{events}");
    assert_eq!(critics.peak, CRITICS, "{events}");
    assert_eq!((writers.starts, writers.active), (TASKS, 0), "{events}");
    // One plan review, one per task and one of the integration.
    assert_eq!((critics.starts, critics.active), (TASKS + 2, 0), "{events}");
    // A writer slot stays taken until its task has been reviewed.
    assert_eq!(writers_before_first_task_review, Some(WRITERS), "{events}");

    // Writers, task checks, task reviews and combined checks, plus the plan
    // review, the integration and its review. Any retry would raise this.
    assert_eq!(usize::try_from(state.attempts)?, 4 * TASKS + 3);

    let mut worktrees = BTreeSet::new();
    for id in &ids {
        let task = &state.tasks[id];
        assert_eq!(task.status, TaskStatus::Done, "{id}: {task:?}");
        let revision = task.revision.as_deref().context("task revision")?;
        let review = task.review.as_ref().context("task review")?;
        assert_eq!(review.revision, revision, "{id}");
        let worktree = task.worktree.as_ref().context("task worktree")?;
        assert_eq!(git(worktree, &["rev-parse", "HEAD"])?, revision, "{id}");
        worktrees.insert(worktree.clone());
        assert_eq!(
            fs::read_to_string(repo.join(format!("{id}.txt")))?,
            format!("{id}\n")
        );
    }
    assert_eq!(worktrees.len(), TASKS);

    // Only the main checkout and the preserved writer worktrees remain.
    let listed = git(&repo, &["worktree", "list", "--porcelain"])?;
    let remaining = listed
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .count();
    assert_eq!(remaining, TASKS + 1, "{listed}");

    let range = format!("{}..main", planned.base);
    let commits = git(&repo, &["rev-list", &range])?;
    assert_eq!(commits.lines().count(), TASKS);
    for commit in commits.lines() {
        let message = git(&repo, &["cat-file", "commit", commit])?;
        assert!(
            message.contains("Signed-off-by: Test <test@example.invalid>"),
            "{message}"
        );
    }
    assert!(git(&repo, &["status", "--porcelain"])?.is_empty());
    Ok(())
}
