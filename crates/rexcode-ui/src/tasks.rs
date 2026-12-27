//! Dashboard tasks, read from the JSON file named by `REXCODE_RUN_PATH`.

use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, ensure};
use rexcode_protocol::ConversationId;

pub const RUN_PATH: &str = "REXCODE_RUN_PATH";
const MAX_BYTES: u64 = 4 << 20;

#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pending,
    Ready,
    Running,
    Review,
    Blocked,
    Integrated,
    Verified,
}

/// Absent optional fields are unknown and must not be shown as empty results.
#[derive(serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub status: Status,
    pub owner: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
    pub worktree: Option<String>,
    pub agent: Option<String>,
    pub pending_input: Option<String>,
    pub tests: Option<String>,
    pub critiques: Option<Vec<String>>,
    pub merge: Option<String>,
    /// Opens the task's chat.
    pub conversation: Option<ConversationId>,
}

#[derive(serde::Deserialize)]
struct Run {
    tasks: Vec<Task>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Dashboard {
    /// `REXCODE_RUN_PATH` is unset.
    #[default]
    NoRun,
    Unreadable(String),
    Loaded(Vec<Task>),
}

impl Dashboard {
    /// Reads the file again on every call, so a view can refresh on a timer.
    pub fn load(path: Option<OsString>) -> Self {
        match path.filter(|path| !path.is_empty()) {
            None => Self::NoRun,
            Some(path) => match read(Path::new(&path)) {
                Ok(tasks) => Self::Loaded(tasks),
                Err(error) => Self::Unreadable(format!("{error:#}")),
            },
        }
    }
}

fn read(path: &Path) -> anyhow::Result<Vec<Task>> {
    // Opening a FIFO would block the caller.
    ensure!(
        path.metadata()
            .with_context(|| format!("cannot read {}", path.display()))?
            .is_file(),
        "{} is not a regular file",
        path.display()
    );
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_BYTES, "run file is too large");
    if let Ok(run) = serde_json::from_slice::<Run>(&bytes) {
        return Ok(run.tasks);
    }
    let run: rexcode_teams::State = serde_json::from_slice(&bytes).context("invalid run file")?;
    use rexcode_teams::{RunStatus, TaskStatus};
    run.plan
        .tasks
        .iter()
        .map(|task| {
            let progress = run.tasks.get(&task.id).context("missing task state")?;
            let status = match progress.status {
                TaskStatus::Pending => Status::Pending,
                TaskStatus::Running => Status::Running,
                TaskStatus::Paused | TaskStatus::Failed => Status::Blocked,
                TaskStatus::Done if run.status == RunStatus::Integrated => Status::Integrated,
                TaskStatus::Done => Status::Verified,
            };
            Ok(Task {
                id: task.id.clone(),
                title: task.subject(),
                status,
                owner: Some(task.files.join(", ")),
                dependencies: task.depends_on.clone(),
                worktree: progress.worktree.as_ref().map(|p| p.display().to_string()),
                agent: Some("Claude Code".into()),
                pending_input: progress.error.clone(),
                tests: progress
                    .revision
                    .as_ref()
                    .map(|rev| format!("Passed at {}", rev.chars().take(8).collect::<String>())),
                critiques: progress.review.as_ref().map(|r| {
                    r.findings
                        .iter()
                        .map(|f| {
                            format!(
                                "{:?} {} — {}\nReproduce by following these steps\n{}",
                                f.severity, f.file, f.impact, f.reproduction
                            )
                        })
                        .collect()
                }),
                merge: run.integration.as_ref().map(|i| i.branch.clone()),
                conversation: None,
            })
        })
        .collect()
}
