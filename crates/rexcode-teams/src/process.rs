//! Cancellable child processes. Output is drained into bounded logs, so a silent
//! or chatty child cannot block the caller.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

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
struct Group(Option<Child>);

fn drain(pipe: impl Read + Send + 'static, path: &Path) -> Result<thread::JoinHandle<Result<()>>> {
    let mut file = File::create(path)?;
    Ok(thread::Builder::new()
        .name("job-log".into())
        .spawn(move || {
            let bytes = io::copy(&mut pipe.take(MAX_OUTPUT_BYTES + 1), &mut file)?;
            ensure!(bytes <= MAX_OUTPUT_BYTES, "job log exceeded 16 MiB");
            Ok(())
        })?)
}

impl Drop for Group {
    fn drop(&mut self) {
        // These fail harmlessly when nothing is left to kill or reap.
        if let Some(child) = &mut self.0 {
            let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
            let _ = child.wait();
        }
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
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    for name in GIT_VARIABLES {
        command.env_remove(name);
    }
    let name = program.to_string_lossy();
    let mut group = Group(Some(
        command
            .spawn()
            .with_context(|| format!("could not start {name}"))?,
    ));
    let child = group.0.as_mut().context("missing child")?;
    let pid = Pid::from_child(child);
    let mut drains = vec![
        drain(child.stdout.take().context("missing stdout")?, &output)?,
        drain(child.stderr.take().context("missing stderr")?, &errors)?,
    ];
    let started = Instant::now();
    let mut status = None;
    let flags = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    let status = loop {
        if status.is_none() && waitid(WaitId::Pid(pid), flags)?.is_some() {
            // Reserve the process group ID until after cleanup.
            let _ = kill_process_group(pid, Signal::KILL);
            status = Some(group.0.take().context("missing child")?.wait()?);
        }
        for i in (0..drains.len()).rev() {
            if drains[i].is_finished() {
                drains
                    .swap_remove(i)
                    .join()
                    .map_err(|_| anyhow::anyhow!("log thread panicked"))??;
            }
        }
        if let Some(exit) = status
            && drains.is_empty()
        {
            break exit;
        }
        ensure!(!job.cancel.exists(), "cancelled");
        ensure!(started.elapsed() < job.timeout, "{name} timed out");
        thread::sleep(POLL);
    };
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
