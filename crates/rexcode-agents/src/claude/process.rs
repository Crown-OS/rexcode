//! Child process lifecycle. Pipes are serviced on helper threads so that
//! cancellation and timeout are observed while the provider is silent.
//!
//! Only the direct child is killed. Helper threads are detached, so a
//! descendant holding a pipe open cannot block the caller.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use super::decode::Decoder;
use crate::{AgentError, EventSink, RunControl};

const POLL: Duration = Duration::from_millis(20);
const EXIT_GRACE: Duration = Duration::from_secs(2);
const STDERR_WAIT: Duration = Duration::from_millis(500);
const STDERR_TAIL_BYTES: usize = 4096;
const MAX_LINE_BYTES: u64 = 16 * 1024 * 1024;
const QUEUED_LINES: usize = 64;

type Line = Result<String, String>;

/// Kills and reaps the child on every exit path.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        // Both calls fail harmlessly if the child has already been reaped.
        let _ = self.0.kill();
        let _ = self.0.wait();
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
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = ChildGuard(command.spawn().map_err(AgentError::Spawn)?);
    let (Some(mut stdin), Some(stdout), Some(stderr)) = (
        child.0.stdin.take(),
        child.0.stdout.take(),
        child.0.stderr.take(),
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
    loop {
        control.check(deadline)?;
        let line = match lines.recv_timeout(POLL) {
            Ok(line) => line.map_err(AgentError::Protocol)?,
            Err(RecvTimeoutError::Timeout) => continue,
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
                && matches!(child.0.try_wait(), Ok(None))
            {
                thread::sleep(POLL);
            }
            return result.map_err(AgentError::Failed);
        }
    }

    let status = wait(&mut child.0, control, deadline)?;
    let detail = diagnostics.recv_timeout(STDERR_WAIT).unwrap_or_default();
    Err(AgentError::Failed(format!(
        "exited without a result ({status}) {}",
        detail.trim()
    )))
}

fn wait(
    child: &mut Child,
    control: &RunControl,
    deadline: Option<Instant>,
) -> Result<ExitStatus, AgentError> {
    loop {
        let status = child
            .try_wait()
            .map_err(|error| AgentError::Failed(format!("could not wait: {error}")))?;
        if let Some(status) = status {
            return Ok(status);
        }
        control.check(deadline)?;
        thread::sleep(POLL);
    }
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
