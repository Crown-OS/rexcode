//! Durable run state, replaced atomically on every transition.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::Plan;

pub(crate) const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Planned,
    Approved,
    Running,
    Paused,
    Failed,
    Cancelled,
    Integrated,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    #[default]
    Pending,
    Running,
    Paused,
    Done,
    Failed,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub severity: Severity,
    pub file: String,
    pub reproduction: String,
    pub impact: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Review {
    pub revision: String,
    pub findings: Vec<Finding>,
    /// A person accepted the serious findings on this revision.
    pub accepted: bool,
}

impl Review {
    pub fn passes(&self) -> bool {
        self.accepted
            || self
                .findings
                .iter()
                .all(|f| matches!(f.severity, Severity::Low | Severity::Medium))
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct TaskState {
    pub status: TaskStatus,
    /// The revision the writer started from.
    pub start: Option<String>,
    /// Set only once the signed-off commit has passed its checks.
    pub revision: Option<String>,
    pub review: Option<Review>,
    pub worktree: Option<PathBuf>,
    pub error: Option<String>,
}

/// An integrated revision that has passed the combined checks.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Integration {
    pub revision: String,
    pub branch: String,
    pub worktree: PathBuf,
    pub review: Option<Review>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct State {
    pub version: u32,
    pub id: String,
    pub repo: PathBuf,
    pub plan: Plan,
    pub target: String,
    pub base: String,
    pub digest: String,
    pub approved: Option<String>,
    pub status: RunStatus,
    pub message: Option<String>,
    pub plan_review: Review,
    pub tasks: BTreeMap<String, TaskState>,
    pub integration: Option<Integration>,
    /// Numbers worktrees, branches and logs so earlier work is never reused.
    pub attempts: u32,
}

pub(crate) fn save(dir: &Path, state: &State) -> Result<()> {
    let temporary = dir.join("state.json.new");
    let mut file = File::create(&temporary)?;
    file.write_all(&serde_json::to_vec_pretty(state)?)?;
    file.sync_all()?;
    fs::rename(&temporary, dir.join("state.json"))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

pub(crate) fn load(dir: &Path) -> Result<State> {
    let bytes = fs::read(dir.join("state.json")).context("run not found")?;
    let state: State = serde_json::from_slice(&bytes).context("run state is corrupt")?;
    ensure!(state.version == VERSION, "unsupported run state version");
    state.plan.validate()?;
    ensure!(
        state.tasks.len() == state.plan.tasks.len()
            && state
                .plan
                .tasks
                .iter()
                .all(|t| state.tasks.contains_key(&t.id)),
        "run state does not match its plan"
    );
    Ok(state)
}

/// Held by the single process changing a run. Released when dropped.
pub(crate) struct RunLock(File);

impl Drop for RunLock {
    fn drop(&mut self) {
        // A concurrent fork can hold a copy until exec even with CLOEXEC.
        let _ = self.0.unlock();
    }
}

pub(crate) fn lock(dir: &Path) -> Result<RunLock> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("lock"))?;
    file.try_lock()
        .context("the run is active in another process")?;
    Ok(RunLock(file))
}
