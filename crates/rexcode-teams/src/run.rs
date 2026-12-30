use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};

use crate::git::{Git, utf8};
use crate::process::{self, Job};
use crate::state::{self, VERSION};
use crate::{Integration, Plan, Review, RunStatus, Schedule, State, TaskState, TaskStatus, agents};

const MAX_CRITICS: usize = 3;
const POLL: Duration = Duration::from_millis(20);

#[derive(Clone, Debug)]
pub struct Config {
    pub state_dir: PathBuf,
    /// Program and leading arguments, for wrappers and test doubles.
    pub claude: Vec<OsString>,
    pub codex: Vec<OsString>,
}

#[derive(Debug)]
pub struct Team {
    config: Config,
}

impl Team {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    /// Records a run for the target's current revision after a plan critique.
    pub fn plan(&self, repo: &Path, plan: Plan) -> Result<State> {
        plan.validate()?;
        let top = Git::new(repo).line(&["rev-parse", "--show-toplevel"])?;
        let repo = fs::canonicalize(top)?;
        let git = Git::new(&repo);
        let target = match &plan.target {
            Some(target) => target.clone(),
            None => git
                .line(&["symbolic-ref", "--short", "HEAD"])
                .context("set a target branch in the plan")?,
        };
        let reference = format!("refs/heads/{target}");
        git.output(&["check-ref-format", &reference])?;
        let base = git.revision(&reference)?;
        let digest = digest(&git, &plan, &target, &base)?;

        fs::create_dir_all(&self.config.state_dir)?;
        let root = fs::canonicalize(&self.config.state_dir)?;
        let common = git.line(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        ensure!(
            !root.starts_with(&repo) && !root.starts_with(fs::canonicalize(common)?),
            "the state directory must be outside the repository"
        );
        utf8(&root)?;
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        use std::sync::atomic::{AtomicU64, Ordering};
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let id = format!("run-{nanos:x}-{:x}-{serial:x}", std::process::id());
        let dir = root.join(&id);
        fs::create_dir(&dir)?;
        fs::create_dir(dir.join("work"))?;
        fs::create_dir(dir.join("logs"))?;
        let _lock = state::lock(&dir)?;

        let tasks: BTreeMap<_, _> = plan
            .tasks
            .iter()
            .map(|task| (task.id.clone(), TaskState::default()))
            .collect();
        let state = State {
            version: VERSION,
            id,
            repo,
            plan,
            target,
            base: base.clone(),
            digest,
            approved: None,
            status: RunStatus::Planned,
            message: None,
            plan_review: Review {
                revision: base.clone(),
                findings: Vec::new(),
                accepted: false,
            },
            tasks,
            integration: None,
            attempts: 0,
        };
        let subject = serde_json::to_string_pretty(&state.plan)?;
        let run = Run::new(&self.config, dir, state);
        let review = run.critique(
            "plan",
            &base,
            &format!("Critique this plan against the repository before approval.\n{subject}"),
        )?;
        run.update(|state| state.plan_review = review)?;
        Ok(run.snapshot())
    }

    pub fn approve(&self, id: &str, digest_shown: &str) -> Result<State> {
        let dir = self.run_dir(id)?;
        let _lock = state::lock(&dir)?;
        let mut state = state::load(&dir)?;
        ensure!(
            state.status == RunStatus::Planned,
            "only a planned run can be approved"
        );
        ensure!(
            digest_shown == state.digest,
            "digest does not match this run"
        );
        verify_digest(&state, digest_shown)?;
        let git = Git::new(&state.repo);
        ensure!(
            git.revision(&format!("refs/heads/{}", state.target))? == state.base,
            "target changed; create a new plan"
        );
        state.approved = Some(digest_shown.to_owned());
        state.status = RunStatus::Approved;
        state::save(&dir, &state)?;
        Ok(state)
    }

    /// Executes or resumes an approved run. Task and integration problems are
    /// reported in the returned status.
    pub fn run(&self, id: &str) -> Result<State> {
        let dir = self.run_dir(id)?;
        let lock = state::lock(&dir)?;
        match fs::remove_file(dir.join("cancel")) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        let state = state::load(&dir)?;
        self.run_locked(dir, state, lock, false)?
            .context("manual run did not start")
    }

    /// A one-shot worker may dispatch only a freshly approved run. Unlike
    /// manual `run`, this never resumes a previously started run or clears a
    /// cancellation marker. The exclusive run lock covers both the eligibility
    /// decision and the entire execution, so a stale observation cannot start
    /// a second worker or bypass another person's approval/cancellation state.
    pub fn run_if_approved(&self, id: &str) -> Result<Option<State>> {
        let dir = self.run_dir(id)?;
        let lock = state::lock(&dir)?;
        let state = state::load(&dir)?;
        if state.status != RunStatus::Approved || cancellation_requested(&dir)? {
            return Ok(None);
        }
        self.run_locked(dir, state, lock, true)
    }

    fn run_locked(
        &self,
        dir: PathBuf,
        state: State,
        _lock: state::RunLock,
        approved_only: bool,
    ) -> Result<Option<State>> {
        if state.status == RunStatus::Integrated {
            return Ok(Some(state));
        }
        let approved = state
            .approved
            .as_deref()
            .context("the run is not approved")?;
        verify_digest(&state, approved)?;
        let git = Git::new(&state.repo);
        let current = git.revision(&format!("refs/heads/{}", state.target))?;
        let integrated = state.integration.as_ref().map(|i| i.revision.as_str());
        ensure!(
            current == state.base || Some(current.as_str()) == integrated,
            "target changed since approval; create a new plan"
        );
        // Cancellation can write its marker without the lock to signal an
        // active worker. Recheck after Git preflight, and leave the marker
        // untouched so the existing execution loop also observes it.
        if approved_only && cancellation_requested(&dir)? {
            return Ok(None);
        }
        let run = Run::new(&self.config, dir, state);
        run.update(|state| {
            state.status = RunStatus::Running;
            state.message = None;
        })?;
        let outcome = run.execute();
        let cancelled = run.cancel.exists();
        run.update(|state| match outcome {
            Ok(status @ RunStatus::Integrated) => state.status = status,
            _ if cancelled => state.status = RunStatus::Cancelled,
            Ok(status) => state.status = status,
            Err(error) => {
                state.status = RunStatus::Failed;
                state.message = Some(format!("{error:#}"));
            }
        })?;
        Ok(Some(run.snapshot()))
    }

    pub fn status(&self, id: &str) -> Result<State> {
        state::load(&self.run_dir(id)?)
    }

    /// Signals an active run to stop, or marks an idle one cancelled.
    pub fn cancel(&self, id: &str) -> Result<State> {
        let dir = self.run_dir(id)?;
        let mut state = state::load(&dir)?;
        ensure!(
            state.status != RunStatus::Integrated,
            "the run is already integrated"
        );
        File::create(dir.join("cancel"))?;
        if let Ok(_lock) = state::lock(&dir) {
            state = state::load(&dir)?;
            if state.status != RunStatus::Integrated {
                state.status = RunStatus::Cancelled;
                state::save(&dir, &state)?;
            }
        }
        Ok(state)
    }

    /// Records a person's decision to proceed despite serious findings.
    pub fn accept(&self, id: &str, revision: &str) -> Result<State> {
        let dir = self.run_dir(id)?;
        let _lock = state::lock(&dir)?;
        let mut state = state::load(&dir)?;
        let pending = |review: &Review| review.revision == revision && !review.passes();
        let mut found = false;
        for task in state.tasks.values_mut() {
            if let Some(review) = task.review.as_mut().filter(|r| pending(r)) {
                review.accepted = true;
                task.status = TaskStatus::Done;
                found = true;
            }
        }
        if let Some(integration) = state.integration.as_mut()
            && let Some(review) = integration.review.as_mut().filter(|r| pending(r))
        {
            review.accepted = true;
            found = true;
        }
        ensure!(found, "no findings await a decision on that revision");
        state::save(&dir, &state)?;
        Ok(state)
    }

    fn run_dir(&self, id: &str) -> Result<PathBuf> {
        ensure!(
            id.starts_with("run-") && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
            "invalid run id"
        );
        let dir = self.config.state_dir.join(id);
        fs::canonicalize(&dir).with_context(|| format!("run {id} not found"))
    }
}

/// Treat every existing directory entry as a cancellation request (including
/// broken symlinks) and propagate unreadable metadata rather than dispatching.
fn cancellation_requested(dir: &Path) -> Result<bool> {
    match fs::symlink_metadata(dir.join("cancel")) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn digest(git: &Git, plan: &Plan, target: &str, base: &str) -> Result<String> {
    // Git supplies the content hash, so no hashing dependency is needed.
    git.hash_plan(&serde_json::to_vec(&(plan, target, base))?)
}

fn verify_digest(state: &State, approved: &str) -> Result<()> {
    let git = Git::new(&state.repo);
    ensure!(
        digest(&git, &state.plan, &state.target, &state.base)? == approved,
        "the approved plan or base revision changed"
    );
    Ok(())
}

/// Limits concurrent critics.
struct Gate {
    free: Mutex<usize>,
    changed: Condvar,
}

struct Pass<'a>(&'a Gate);

impl Gate {
    fn enter(&self) -> Pass<'_> {
        let mut free = guard(&self.free);
        while *free == 0 {
            free = self
                .changed
                .wait(free)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *free -= 1;
        Pass(self)
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        *guard(&self.0.free) += 1;
        self.0.changed.notify_one();
    }
}

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Run<'a> {
    config: &'a Config,
    dir: PathBuf,
    cancel: PathBuf,
    repo: PathBuf,
    plan: Plan,
    base: String,
    state: Mutex<State>,
    /// Git does not tolerate concurrent worktree and ref administration well.
    admin: Mutex<()>,
    critics: Gate,
}

impl<'a> Run<'a> {
    fn new(config: &'a Config, dir: PathBuf, state: State) -> Self {
        Self {
            config,
            cancel: dir.join("cancel"),
            dir,
            repo: state.repo.clone(),
            plan: state.plan.clone(),
            base: state.base.clone(),
            state: Mutex::new(state),
            admin: Mutex::new(()),
            critics: Gate {
                free: Mutex::new(MAX_CRITICS),
                changed: Condvar::new(),
            },
        }
    }

    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> Result<T> {
        let mut state = guard(&self.state);
        let value = change(&mut state);
        state::save(&self.dir, &state)?;
        Ok(value)
    }

    fn task<T>(&self, id: &str, change: impl FnOnce(&mut TaskState) -> T) -> Result<T> {
        self.update(|state| change(state.tasks.entry(id.to_owned()).or_default()))
    }

    fn snapshot(&self) -> State {
        guard(&self.state).clone()
    }

    fn worktree(&self, name: &str, branch: Option<&str>, revision: &str) -> Result<PathBuf> {
        let path = self.dir.join("work").join(name);
        let _admin = guard(&self.admin);
        Git::new(&self.repo).add_worktree(&path, branch, revision)?;
        Ok(path)
    }

    fn remove_worktree(&self, path: &Path) -> Result<()> {
        let _admin = guard(&self.admin);
        Git::new(&self.repo).remove_worktree(path)
    }

    fn next_attempt(&self) -> Result<u32> {
        self.update(|state| {
            state.attempts += 1;
            state.attempts
        })
    }

    fn process(&self, argv: &[OsString], cwd: &Path, name: &str, input: &str) -> Result<String> {
        process::run(&Job {
            argv,
            cwd,
            log: &self.dir.join("logs").join(name),
            input,
            cancel: &self.cancel,
            timeout: Duration::from_secs(self.plan.timeout_seconds),
        })
    }

    /// Runs checks in a fresh checkout, so they see the commit and nothing else.
    fn check(&self, revision: &str, checks: &[Vec<String>]) -> Result<()> {
        for argv in checks {
            let name = format!("check-{}", self.next_attempt()?);
            let path = self.worktree(&name, None, revision)?;
            let argv: Vec<OsString> = argv.iter().map(Into::into).collect();
            self.process(&argv, &path, &name, "")
                .context("check failed")?;
            let git = Git::new(&path);
            ensure!(
                git.revision("HEAD")? == revision
                    && git
                        .output(&["status", "--porcelain", "--untracked-files=no"])?
                        .is_empty(),
                "a check changed tracked files; see {}",
                path.display()
            );
            self.remove_worktree(&path)?;
        }
        Ok(())
    }

    fn critique(&self, label: &str, revision: &str, subject: &str) -> Result<Review> {
        let _pass = self.critics.enter();
        let name = format!("review-{}", self.next_attempt()?);
        let path = self.worktree(&name, None, revision)?;
        let log = self.dir.join("logs").join(&name);
        let schema = log.with_extension("schema.json");
        let answer = log.with_extension("answer.json");
        fs::write(&schema, agents::schema())?;
        let argv = agents::critic_argv(&self.config.codex, &schema, &answer);
        let prompt = format!(
            "Review: {label}\nRevision: {revision}\nDo not modify anything. Report each finding \
             with severity, affected file, reproduction and impact. Return the revision exactly.\n\n\
             {subject}\n"
        );
        self.process(&argv, &path, &name, &prompt)
            .context("Codex critique failed")?;
        let review = agents::parse_review(
            &fs::read(&answer).context("Codex returned no critique")?,
            revision,
        )?;
        let git = Git::new(&path);
        ensure!(
            git.revision("HEAD")? == revision && git.is_clean()?,
            "the read-only critic changed its worktree"
        );
        self.remove_worktree(&path)?;
        Ok(review)
    }

    /// Produces a signed-off, checked commit for one task.
    fn write(&self, index: usize, schedule: &Schedule) -> Result<(String, String)> {
        let task = &self.plan.tasks[index];
        let attempt = self.next_attempt()?;
        let name = format!("{}-{attempt}", task.id);
        let branch = format!("rexcode-team/{}/{name}", guard(&self.state).id);
        let path = self.worktree(&name, Some(&branch), &self.base)?;
        self.task(&task.id, |t| t.worktree = Some(path.clone()))?;
        let git = Git::new(&path);
        for &other in &schedule.order {
            if schedule.ancestors[index].contains(&other) {
                let id = &self.plan.tasks[other].id;
                let revision = guard(&self.state)
                    .tasks
                    .get(id)
                    .and_then(|t| t.revision.clone())
                    .with_context(|| format!("dependency {id} has no commit"))?;
                git.output(&["cherry-pick", "-s", &revision])?;
            }
        }
        let start = git.revision("HEAD")?;
        let link = fs::read(path.join(".git"))?;

        let argv = agents::writer_argv(&self.config.claude, task);
        let output = self
            .process(&argv, &path, &name, &agents::writer_prompt(task))
            .context("Claude writer failed")?;
        agents::check_writer_result(&output)?;

        ensure!(
            fs::read(path.join(".git")).is_ok_and(|now| now == link)
                && git.line(&["symbolic-ref", "--short", "HEAD"])? == branch
                && git.revision("HEAD")? == start,
            "the writer changed Git metadata"
        );
        let changed = git.dirty_paths()?;
        ensure!(!changed.is_empty(), "the writer changed nothing");
        if let Some(stray) = changed.iter().find(|file| !task.owns(file)) {
            bail!("the writer changed {stray:?}, which the task does not own");
        }
        let mut add = vec!["add", "--"];
        add.extend(changed.iter().map(String::as_str));
        git.output(&add)?;
        git.reject_staged_links()?;
        git.output(&["commit", "-s", "-m", &task.subject()])?;
        let revision = git.revision("HEAD")?;
        git.ensure_signoff(&revision)?;
        ensure!(
            git.changed(&start, &revision)?.iter().all(|f| task.owns(f)),
            "the commit exceeds task ownership"
        );
        self.check(&revision, &task.checks)?;
        Ok((start, revision))
    }

    fn advance_task(&self, index: usize, schedule: &Schedule) -> Result<()> {
        let task = &self.plan.tasks[index];
        let mut current = self.task(&task.id, |t| {
            t.status = TaskStatus::Running;
            t.error = None;
            t.clone()
        })?;
        if current.revision.is_none() {
            let (start, revision) = self.write(index, schedule)?;
            current = self.task(&task.id, |t| {
                t.start = Some(start);
                t.revision = Some(revision);
                t.review = None;
                t.clone()
            })?;
        }
        let revision = current.revision.context("task has no commit")?;
        let review = match current.review {
            Some(review) if review.revision == revision => review,
            _ => {
                let start = current.start.context("task has no start revision")?;
                self.critique(
                    &format!("task-{}", task.id),
                    &revision,
                    &format!(
                        "Review the changes in `git diff {start} {revision}`.\nTask: {}",
                        task.prompt
                    ),
                )?
            }
        };
        self.task(&task.id, |t| {
            t.status = if review.passes() {
                TaskStatus::Done
            } else {
                TaskStatus::Paused
            };
            t.review = Some(review);
        })
    }

    fn done(&self, index: usize) -> bool {
        guard(&self.state)
            .tasks
            .get(&self.plan.tasks[index].id)
            .is_some_and(|t| t.revision.is_some() && t.review.as_ref().is_some_and(Review::passes))
    }

    fn execute(&self) -> Result<RunStatus> {
        let schedule = self.plan.schedule()?;
        let mut started: BTreeSet<usize> = (0..self.plan.tasks.len())
            .filter(|&index| self.done(index))
            .collect();
        thread::scope(|scope| -> Result<()> {
            let mut running = Vec::new();
            loop {
                for &index in &schedule.order {
                    if running.len() < self.plan.max_writers
                        && !self.cancel.exists()
                        && !started.contains(&index)
                        && schedule.ancestors[index].iter().all(|&a| self.done(a))
                    {
                        started.insert(index);
                        let schedule = &schedule;
                        running.push((
                            index,
                            scope.spawn(move || self.advance_task(index, schedule)),
                        ));
                    }
                }
                if running.is_empty() {
                    return Ok(());
                }
                thread::sleep(POLL);
                let mut position = 0;
                while position < running.len() {
                    if !running[position].1.is_finished() {
                        position += 1;
                        continue;
                    }
                    let (index, handle) = running.swap_remove(position);
                    let result = handle
                        .join()
                        .unwrap_or_else(|_| Err(anyhow!("task worker panicked")));
                    if let Err(error) = result {
                        self.task(&self.plan.tasks[index].id, |t| {
                            t.status = TaskStatus::Failed;
                            t.error = Some(format!("{error:#}"));
                        })?;
                    }
                }
            }
        })?;
        ensure!(!self.cancel.exists(), "cancelled");

        if (0..self.plan.tasks.len()).all(|index| self.done(index)) {
            return self.integrate(&schedule);
        }
        let state = self.snapshot();
        if state.tasks.values().any(|t| t.status == TaskStatus::Failed) {
            Ok(RunStatus::Failed)
        } else {
            Ok(RunStatus::Paused)
        }
    }

    fn integrate(&self, schedule: &Schedule) -> Result<RunStatus> {
        let existing = self.snapshot().integration;
        let mut integration = match existing {
            Some(integration) => integration,
            None => self.combine(schedule)?,
        };
        let review = match integration.review.take() {
            Some(review) if review.revision == integration.revision => review,
            _ => self.critique(
                "integration",
                &integration.revision,
                &format!(
                    "Review the integrated changes in `git diff {} {}`.\nGoal: {}",
                    self.base, integration.revision, self.plan.goal
                ),
            )?,
        };
        let passes = review.passes();
        integration.review = Some(review);
        self.update(|state| state.integration = Some(integration.clone()))?;
        if !passes {
            return Ok(RunStatus::Paused);
        }
        ensure!(!self.cancel.exists(), "cancelled");
        let git = Git::new(&self.repo);
        git.fast_forward(&self.snapshot().target, &self.base, &integration.revision)?;
        // Leave changed worktrees intact, even if only ignored files changed.
        let checkout = Git::new(&integration.worktree);
        if checkout.revision("HEAD").ok().as_ref() == Some(&integration.revision)
            && checkout
                .output(&["status", "--porcelain", "--ignored"])
                .is_ok_and(|s| s.is_empty())
            && self.remove_worktree(&integration.worktree).is_ok()
        {
            // Delete only the exact ref we integrated.
            let reference = format!("refs/heads/{}", integration.branch);
            let _ = git.output(&["update-ref", "-d", &reference, &integration.revision]);
        }
        Ok(RunStatus::Integrated)
    }

    /// Cherry-picks every task onto a temporary branch and rechecks the result.
    fn combine(&self, schedule: &Schedule) -> Result<Integration> {
        let attempt = self.next_attempt()?;
        let name = format!("integration-{attempt}");
        let state = self.snapshot();
        let branch = format!("rexcode-team/{}/{name}", state.id);
        let worktree = self.worktree(&name, Some(&branch), &self.base)?;
        let git = Git::new(&worktree);
        let mut checks: Vec<Vec<String>> = Vec::new();
        for &index in &schedule.order {
            let task = &self.plan.tasks[index];
            let revision = state
                .tasks
                .get(&task.id)
                .and_then(|t| t.revision.as_deref())
                .context("task has no commit")?;
            git.output(&["cherry-pick", "-s", revision])
                .with_context(|| format!("could not integrate task {}", task.id))?;
            git.ensure_signoff("HEAD")?;
            checks.extend(task.checks.iter().cloned());
        }
        checks.extend(self.plan.checks.iter().cloned());
        let mut seen = BTreeSet::new();
        checks.retain(|argv| seen.insert(argv.clone()));
        let revision = git.revision("HEAD")?;
        ensure!(
            git.changed(&self.base, &revision)?.iter().all(|file| self
                .plan
                .tasks
                .iter()
                .any(|t| t.owns(file))),
            "integration exceeds task ownership"
        );
        self.check(&revision, &checks)?;
        let integration = Integration {
            revision,
            branch,
            worktree,
            review: None,
        };
        self.update(|state| state.integration = Some(integration.clone()))?;
        Ok(integration)
    }
}
