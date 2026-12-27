//! Child process lifecycle. Pipes are serviced on helper threads so that
//! cancellation and timeout are observed while the provider is silent.
//!
//! The child leads its own process group, and the whole group is killed when a
//! run ends for any reason. A descendant that moves to another group is out of
//! reach; helper threads are detached, so it cannot block the caller by holding
//! a pipe open.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

use super::decode::Decoder;
use crate::{AgentError, EventSink, RunControl};

const POLL: Duration = Duration::from_millis(20);
const EXIT_GRACE: Duration = Duration::from_secs(2);
/// How long output may stay silent but open after the child has exited.
const DRAIN_WAIT: Duration = Duration::from_millis(500);
const STDERR_WAIT: Duration = Duration::from_millis(500);
const STDERR_TAIL_BYTES: usize = 4096;
const MAX_LINE_BYTES: u64 = 16 * 1024 * 1024;
const QUEUED_LINES: usize = 64;

type Line = Result<String, String>;

/// Kills the process group and reaps the child on every exit path.
///
/// The group is only signalled while the child is unreaped, because until then
/// its process ID, which names the group, cannot be reused.
struct ChildGuard {
    child: Child,
    group: Pid,
    reaped: bool,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        let group = Pid::from_child(&child);
        Self {
            child,
            group,
            reaped: false,
        }
    }

    /// Checks for exit without reaping.
    fn has_exited(&self) -> Result<bool, AgentError> {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        waitid(WaitId::Pid(self.group), options)
            .map(|status| status.is_some())
            .map_err(|error| AgentError::Failed(format!("could not wait: {error}")))
    }

    fn kill_group(&self) {
        // Fails harmlessly when nothing in the group is still running.
        let _ = kill_process_group(self.group, Signal::KILL);
    }

    fn reap(&mut self) -> std::io::Result<ExitStatus> {
        self.kill_group();
        // Covers a child that has left its group. Fails harmlessly otherwise.
        let _ = self.child.kill();
        let status = self.child.wait()?;
        self.reaped = true;
        Ok(status)
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.reaped {
            // A destructor has no way to report a failed wait.
            let _ = self.reap();
        }
    }
}

pub(super) fn run(
    mut command: Command,
    prompt: &str,
    control: &RunControl,
    sink: &mut EventSink<'_>,
) -> Result<(), AgentError> {
    let deadline = control.deadline();
    control.check(deadline)?;
    command
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = ChildGuard::new(command.spawn().map_err(AgentError::Spawn)?);
    let (Some(mut stdin), Some(stdout), Some(stderr)) = (
        child.child.stdin.take(),
        child.child.stdout.take(),
        child.child.stderr.take(),
    ) else {
        return Err(AgentError::Failed("provider pipes unavailable".to_owned()));
    };

    let prompt = prompt.to_owned();
    thread::spawn(move || {
        // A child that exits early breaks the pipe; its result or exit status
        // describes that failure better than the write error would.
        let _ = stdin.write_all(prompt.as_bytes());
    });
    let lines = read_lines(stdout);
    let diagnostics = read_tail(stderr);

    let mut decoder = Decoder::default();
    let mut drain_until = None;
    loop {
        control.check(deadline)?;
        if drain_until.is_none() && child.has_exited()? {
            // Descendants left behind would otherwise hold the pipes open.
            child.kill_group();
            drain_until = Some(Instant::now() + DRAIN_WAIT);
        }
        let line = match lines.recv_timeout(POLL) {
            Ok(line) => line.map_err(AgentError::Protocol)?,
            Err(RecvTimeoutError::Timeout) => {
                if drain_until.is_some_and(|limit| Instant::now() >= limit) {
                    break;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let decoded = decoder.decode(&line)?;
        for event in decoded.events {
            control.check(deadline)?;
            sink(event).map_err(AgentError::Sink)?;
        }
        if let Some(result) = decoded.result {
            // Let the provider finish its own cleanup before the guard acts.
            let grace = Instant::now() + EXIT_GRACE;
            while Instant::now() < grace
                && control.check(deadline).is_ok()
                && matches!(child.has_exited(), Ok(false))
            {
                thread::sleep(POLL);
            }
            return result.map_err(AgentError::Failed);
        }
    }

    while !child.has_exited()? {
        control.check(deadline)?;
        thread::sleep(POLL);
    }
    let status = child
        .reap()
        .map_err(|error| AgentError::Failed(format!("could not wait: {error}")))?;
    let detail = diagnostics.recv_timeout(STDERR_WAIT).unwrap_or_default();
    Err(AgentError::Failed(format!(
        "exited without a result ({status}) {}",
        detail.trim()
    )))
}

fn read_lines(stdout: ChildStdout) -> Receiver<Line> {
    let (sender, receiver) = mpsc::sync_channel(QUEUED_LINES);
    thread::spawn(move || forward_lines(BufReader::new(stdout), &sender));
    receiver
}

fn forward_lines(mut reader: impl BufRead, sender: &SyncSender<Line>) {
    loop {
        let mut bytes = Vec::new();
        let read = (&mut reader)
            .take(MAX_LINE_BYTES + 1)
            .read_until(b'\n', &mut bytes);
        let line = match read {
            Ok(0) => return,
            Ok(_) if bytes.len() as u64 > MAX_LINE_BYTES => Err("line too long".to_owned()),
            Ok(_) => String::from_utf8(bytes).map_err(|_| "line is not UTF-8".to_owned()),
            Err(error) => Err(format!("could not read output: {error}")),
        };
        let failed = line.is_err();
        if sender.send(line).is_err() || failed {
            return;
        }
    }
}

/// Drains stderr, keeping only its end.
fn read_tail(mut stderr: ChildStderr) -> Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut tail = Vec::new();
        let mut buffer = [0; 1024];
        while let Ok(count @ 1..) = stderr.read(&mut buffer) {
            tail.extend_from_slice(&buffer[..count]);
            let excess = tail.len().saturating_sub(STDERR_TAIL_BYTES);
            tail.drain(..excess);
        }
        // The run may have ended without needing diagnostics.
        let _ = sender.send(String::from_utf8_lossy(&tail).into_owned());
    });
    receiver
}
