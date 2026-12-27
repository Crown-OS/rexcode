//! Agent process lifecycle. All pipes are serviced on helper threads so that
//! cancellation and timeout are observed while the agent is silent or not
//! reading.
//!
//! The agent leads its own process group, and the whole group is killed when
//! this value is dropped. A descendant that moves to another group is out of
//! reach; helper threads are detached, so it cannot block the caller.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use crate::guard::ChildGuard;
use serde_json::Value;

use crate::{AgentError, RunControl};

const POLL: Duration = Duration::from_millis(20);
/// How long output may stay silent but open after the agent has exited.
const DRAIN_WAIT: Duration = Duration::from_millis(500);
const STDERR_WAIT: Duration = Duration::from_millis(500);
const STDERR_TAIL_BYTES: usize = 4096;
const MAX_LINE_BYTES: u64 = 16 * 1024 * 1024;
const QUEUED_LINES: usize = 64;
const QUEUED_MESSAGES: usize = 64;

type Line = Result<String, String>;

pub(super) enum Received {
    Line(String),
    /// Nothing arrived within one polling interval.
    Idle,
    /// No more output will be read.
    Closed,
}

pub(super) struct Agent {
    child: ChildGuard,
    /// `None` once the agent's input has been closed.
    input: Option<SyncSender<Vec<u8>>>,
    lines: Receiver<Line>,
    diagnostics: Receiver<String>,
    drain_until: Option<Instant>,
}

impl Agent {
    pub(super) fn spawn(mut command: Command) -> Result<Self, AgentError> {
        command
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = ChildGuard::new(command.spawn().map_err(AgentError::Spawn)?);
        let (Some(stdin), Some(stdout), Some(stderr)) = (
            child.child.stdin.take(),
            child.child.stdout.take(),
            child.child.stderr.take(),
        ) else {
            return Err(AgentError::Failed("provider pipes unavailable".to_owned()));
        };
        Ok(Self {
            child,
            input: Some(write_messages(stdin)),
            lines: read_lines(stdout),
            diagnostics: read_tail(stderr),
            drain_until: None,
        })
    }

    /// Queues one message without blocking.
    pub(super) fn send(&self, message: &Value) -> Result<(), AgentError> {
        let Some(input) = &self.input else {
            return Ok(());
        };
        let mut bytes = message.to_string().into_bytes();
        bytes.push(b'\n');
        match input.try_send(bytes) {
            // A broken pipe means the agent is going away; its exit status
            // describes that better than the write error would.
            Ok(()) | Err(TrySendError::Disconnected(_)) => Ok(()),
            Err(TrySendError::Full(_)) => Err(AgentError::Protocol(
                "agent is not reading its input".to_owned(),
            )),
        }
    }

    pub(super) fn receive(&mut self) -> Result<Received, AgentError> {
        if self.drain_until.is_none() && self.child.has_exited()? {
            // Descendants left behind would otherwise hold the pipes open.
            self.child.kill_group();
            self.drain_until = Some(Instant::now() + DRAIN_WAIT);
        }
        match self.lines.recv_timeout(POLL) {
            Ok(line) => line.map(Received::Line).map_err(AgentError::Protocol),
            Err(RecvTimeoutError::Timeout) => {
                if self
                    .drain_until
                    .is_some_and(|limit| Instant::now() >= limit)
                {
                    Ok(Received::Closed)
                } else {
                    Ok(Received::Idle)
                }
            }
            Err(RecvTimeoutError::Disconnected) => Ok(Received::Closed),
        }
    }

    /// Describes why output ended before the run had a result.
    pub(super) fn exit_error(
        &mut self,
        control: &RunControl,
        deadline: Option<Instant>,
    ) -> AgentError {
        loop {
            match self.child.has_exited() {
                Ok(true) => break,
                Ok(false) => {}
                Err(error) => return error,
            }
            if let Err(error) = control.check(deadline) {
                return error;
            }
            thread::sleep(POLL);
        }
        match self.child.reap() {
            Ok(status) => {
                let detail = self
                    .diagnostics
                    .recv_timeout(STDERR_WAIT)
                    .unwrap_or_default();
                AgentError::Failed(format!(
                    "exited without a result ({status}) {}",
                    detail.trim()
                ))
            }
            Err(error) => AgentError::Failed(format!("could not wait: {error}")),
        }
    }

    /// Closes the agent's input and lets it finish its own cleanup for up to
    /// `grace`. Dropping the value kills whatever is left.
    pub(super) fn finish(
        &mut self,
        grace: Duration,
        control: &RunControl,
        deadline: Option<Instant>,
    ) {
        self.input = None;
        let limit = Instant::now() + grace;
        while Instant::now() < limit
            && control.check(deadline).is_ok()
            && matches!(self.child.has_exited(), Ok(false))
        {
            thread::sleep(POLL);
        }
    }
}

fn write_messages(mut stdin: ChildStdin) -> SyncSender<Vec<u8>> {
    let (sender, receiver) = mpsc::sync_channel::<Vec<u8>>(QUEUED_MESSAGES);
    thread::spawn(move || {
        for message in receiver {
            if stdin.write_all(&message).is_err() {
                return;
            }
        }
    });
    sender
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
