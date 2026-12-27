//! Reusable project actions that run only after explicit approval.
//!
//! Actions are declared in the project, which is untrusted. Approvals are kept
//! outside it and bind the project root to one exact definition.

use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal};
use serde::{Deserialize, Serialize};

use crate::{Error, RelativePath, Result, Revision, Workspace};

pub const CONFIG_PATH: &str = ".rexcode/actions.json";
const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_TIMEOUT_SECONDS: u64 = 24 * 60 * 60;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub name: String,
    /// Program and arguments. No shell is involved unless named here.
    pub argv: Vec<String>,
    /// Working directory relative to the project root.
    #[serde(default)]
    pub directory: String,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
}

fn default_timeout() -> u64 {
    600
}

impl Action {
    /// Identifies this exact definition.
    pub fn digest(&self) -> Result<Revision> {
        let encoded = serde_json::to_vec(self).map_err(io::Error::from)?;
        Ok(Revision::of(&encoded))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    actions: Vec<Action>,
}

/// Reads the project's declared actions. A missing file declares none.
pub fn load(workspace: &Workspace) -> Result<Vec<Action>> {
    let text = match workspace.read(CONFIG_PATH) {
        Ok(document) => document.text,
        Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let config: Config =
        serde_json::from_str(&text).map_err(|error| Error::Config(error.to_string()))?;
    let mut names = BTreeSet::new();
    for action in &config.actions {
        let invalid = |reason: &str| Error::Config(format!("{:?} {reason}", action.name));
        if action.name.is_empty() || !names.insert(&action.name) {
            return Err(invalid("needs a unique, non-empty name"));
        }
        if action.argv.first().is_none_or(|program| program.is_empty())
            || action.argv.iter().any(|word| word.contains('\0'))
        {
            return Err(invalid("needs a program and arguments without NUL"));
        }
        if !(1..=MAX_TIMEOUT_SECONDS).contains(&action.timeout_seconds) {
            return Err(invalid("has a timeout outside 1 second to 1 day"));
        }
        RelativePath::parse(&action.directory)?;
    }
    Ok(config.actions)
}

pub fn find(workspace: &Workspace, name: &str) -> Result<Action> {
    load(workspace)?
        .into_iter()
        .find(|action| action.name == name)
        .ok_or_else(|| Error::UnknownAction(name.into()))
}

/// Approval records for one user.
#[derive(Debug)]
pub struct Approvals {
    directory: PathBuf,
}

impl Approvals {
    /// Opens the store, which must be outside the project it approves.
    pub fn open(directory: impl AsRef<Path>, workspace: &Workspace) -> Result<Self> {
        let directory = directory.as_ref();
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
        let directory = fs::canonicalize(directory)?;
        if directory.starts_with(workspace.root_path()) {
            return Err(Error::Config(
                "the approval store cannot be inside the project".into(),
            ));
        }
        Ok(Self { directory })
    }

    /// Approves the action only if it still matches the reviewed digest.
    pub fn approve(&self, workspace: &Workspace, name: &str, reviewed: &Revision) -> Result<()> {
        let digest = find(workspace, name)?.digest()?;
        if digest != *reviewed {
            return Err(Error::NotApproved {
                name: name.into(),
                digest,
            });
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(self.record(workspace, name))?;
        file.write_all(digest.as_str().as_bytes())?;
        file.sync_all()?;
        Ok(())
    }

    pub fn revoke(&self, workspace: &Workspace, name: &str) -> Result<()> {
        match fs::remove_file(self.record(workspace, name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    pub fn is_approved(&self, workspace: &Workspace, action: &Action) -> Result<bool> {
        match fs::read_to_string(self.record(workspace, &action.name)) {
            Ok(digest) => Ok(digest == action.digest()?.as_str()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn record(&self, workspace: &Workspace, name: &str) -> PathBuf {
        let mut key = workspace.root_path().as_os_str().as_bytes().to_vec();
        key.push(0);
        key.extend_from_slice(name.as_bytes());
        self.directory.join(Revision::of(&key).as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    Exited,
    TimedOut,
    Cancelled,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub ending: Ending,
    /// Absent when a signal ended the program.
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// Set when output was dropped or a detached process kept a pipe open.
    pub truncated: bool,
}

impl Report {
    pub fn succeeded(&self) -> bool {
        self.ending == Ending::Exited && self.exit_code == Some(0)
    }
}

/// Runs an approved action to completion.
///
/// The approval covers the definition, not the contents of any script or
/// program it runs. The process group is killed on exit, timeout or
/// cancellation; a process that leaves the group can outlive it.
pub fn run(
    workspace: &Workspace,
    approvals: &Approvals,
    name: &str,
    cancel: &AtomicBool,
) -> Result<Report> {
    let action = find(workspace, name)?;
    if !approvals.is_approved(workspace, &action)? {
        return Err(Error::NotApproved {
            name: name.into(),
            digest: action.digest()?,
        });
    }
    let relative = RelativePath::parse(&action.directory)?;
    let directory = workspace.directory(relative.components())?;
    let Some((program, arguments)) = action.argv.split_first() else {
        return Err(Error::Config("an action needs a program".into()));
    };
    let mut child = Command::new(program)
        .args(arguments)
        // Enter the directory already opened, even if its path is replaced.
        .current_dir(format!("/proc/self/fd/{}", directory.as_raw_fd()))
        .env("PWD", workspace.root_path().join(relative.to_string()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let group = Pid::from_child(&child);
    let (done, finished) = mpsc::channel();
    let stdout = capture(child.stdout.take(), done.clone());
    let stderr = capture(child.stderr.take(), done);

    let deadline = Instant::now() + Duration::from_secs(action.timeout_seconds);
    let waited = loop {
        match child.try_wait() {
            Ok(Some(_)) => break Ok(Ending::Exited),
            Ok(None) if cancel.load(Ordering::Relaxed) => break Ok(Ending::Cancelled),
            Ok(None) if Instant::now() >= deadline => break Ok(Ending::TimedOut),
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(error) => break Err(error),
        }
    };
    // The group may already be empty.
    let _ = rustix::process::kill_process_group(group, Signal::KILL);
    let status = child.wait()?;
    let ending = waited?;

    let drain_deadline = Instant::now() + DRAIN_TIMEOUT;
    let drained = (0..2).all(|_| {
        finished
            .recv_timeout(drain_deadline.saturating_duration_since(Instant::now()))
            .is_ok()
    });
    let (stdout, stdout_dropped) = collected(&stdout);
    let (stderr, stderr_dropped) = collected(&stderr);
    Ok(Report {
        ending,
        exit_code: status.code(),
        stdout,
        stderr,
        truncated: !drained || stdout_dropped || stderr_dropped,
    })
}

#[derive(Default)]
struct Captured {
    bytes: Vec<u8>,
    dropped: bool,
}

fn capture(pipe: Option<impl Read + Send + 'static>, done: Sender<()>) -> Arc<Mutex<Captured>> {
    let captured = Arc::new(Mutex::new(Captured::default()));
    let shared = Arc::clone(&captured);
    thread::spawn(move || {
        if let Some(mut pipe) = pipe {
            let mut chunk = [0_u8; 8192];
            loop {
                let read = match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => read,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let mut captured = shared.lock().unwrap_or_else(PoisonError::into_inner);
                let kept = read.min(MAX_OUTPUT_BYTES - captured.bytes.len());
                captured.bytes.extend_from_slice(&chunk[..kept]);
                captured.dropped |= kept < read;
            }
        }
        // The receiver is gone if it stopped waiting.
        let _ = done.send(());
    });
    captured
}

fn collected(captured: &Mutex<Captured>) -> (String, bool) {
    let captured = captured.lock().unwrap_or_else(PoisonError::into_inner);
    (
        String::from_utf8_lossy(&captured.bytes).into_owned(),
        captured.dropped,
    )
}
