//! Cancellable child processes. Input and output go through files, so a silent
//! or chatty child cannot block the caller.

use std::ffi::OsString;
use std::fs::{self, File};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use rustix::process::{Pid, Signal, kill_process_group};

const POLL: Duration = Duration::from_millis(20);
const MAX_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

/// Variables that would redirect Git away from the assigned worktree.
pub(crate) const GIT_VARIABLES: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_NAMESPACE",
];

pub(crate) struct Job<'a> {
    pub argv: &'a [OsString],
    pub cwd: &'a Path,
    /// Path prefix for the `.in`, `.out` and `.err` files.
    pub log: &'a Path,
    pub input: &'a str,
    pub cancel: &'a Path,
    pub timeout: Duration,
}

/// Kills the whole process group on every exit path, including stragglers left
/// behind by a child that exited normally.
struct Group(Child);

impl Drop for Group {
    fn drop(&mut self) {
        // These fail harmlessly when nothing is left to kill or reap.
        let _ = kill_process_group(Pid::from_child(&self.0), Signal::KILL);
        let _ = self.0.wait();
    }
}

/// Runs to completion and returns standard output. Any other outcome is an error.
pub(crate) fn run(job: &Job<'_>) -> Result<String> {
    ensure!(!job.cancel.exists(), "cancelled");
    let Some((program, arguments)) = job.argv.split_first() else {
        bail!("empty command");
    };
    let input = job.log.with_extension("in");
    let output = job.log.with_extension("out");
    let errors = job.log.with_extension("err");
    fs::write(&input, job.input)?;
    let mut command = Command::new(program);
    command
        .args(arguments)
        .current_dir(job.cwd)
        .stdin(Stdio::from(File::open(&input)?))
        .stdout(Stdio::from(File::create(&output)?))
        .stderr(Stdio::from(File::create(&errors)?))
        .process_group(0);
    for name in GIT_VARIABLES {
        command.env_remove(name);
    }
    let name = program.to_string_lossy();
    let mut group = Group(
        command
            .spawn()
            .with_context(|| format!("could not start {name}"))?,
    );
    let started = Instant::now();
    let status = loop {
        if let Some(status) = group.0.try_wait()? {
            break status;
        }
        ensure!(!job.cancel.exists(), "cancelled");
        ensure!(started.elapsed() < job.timeout, "{name} timed out");
        thread::sleep(POLL);
    };
    drop(group);
    ensure!(
        status.success(),
        "{name} failed ({status}); see {}",
        errors.display()
    );
    ensure!(
        fs::metadata(&output)?.len() <= MAX_OUTPUT_BYTES,
        "{name} produced too much output"
    );
    Ok(String::from_utf8_lossy(&fs::read(&output)?).into_owned())
}
