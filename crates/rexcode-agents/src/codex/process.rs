//! Child process lifecycle. Pipes are serviced on helper threads so that
//! cancellation and timeout are observed while the server is silent or not
//! reading.
//!
//! The child leads a process group owned by the run guard.
use crate::guard::ChildGuard;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::session::Session;
use crate::{AgentError, EventSink, RunControl};

const POLL: Duration = Duration::from_millis(20);
const EXIT_GRACE: Duration = Duration::from_secs(2);
const INTERRUPT_GRACE: Duration = Duration::from_millis(500);
const STDERR_WAIT: Duration = Duration::from_millis(500);
const STDERR_TAIL_BYTES: usize = 4096;
const MAX_LINE_BYTES: u64 = 16 * 1024 * 1024;
const QUEUED_LINES: usize = 64;

type Line = Result<String, String>;

struct Server {
    child: ChildGuard,
    /// `None` once the server's input has been closed.
    input: Option<Sender<Value>>,
    lines: Receiver<Line>,
    diagnostics: Receiver<String>,
}

impl Server {
    fn send(&self, message: Value) {
        // The writer stops only when the server stops reading; its output or
        // exit status describes that failure better than a write error would.
        if let Some(input) = &self.input {
            let _ = input.send(message);
        }
    }
}

pub(super) fn run(
    mut command: Command,
    prompt: &str,
    model: Option<&str>,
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
    let (Some(stdin), Some(stdout), Some(stderr)) = (
        child.child.stdin.take(),
        child.child.stdout.take(),
        child.child.stderr.take(),
    ) else {
        return Err(AgentError::Failed("provider pipes unavailable".to_owned()));
    };
    let mut server = Server {
        child,
        input: Some(write_messages(stdin)),
        lines: read_lines(stdout),
        diagnostics: read_tail(stderr),
    };

    let mut session = Session::new(prompt, model);
    server.send(session.initialize());
    let outcome = converse(&mut server, &mut session, control, deadline, sink);
    if matches!(outcome, Err(AgentError::Cancelled | AgentError::TimedOut)) {
        interrupt(&server, &mut session);
    }
    outcome
}

fn converse(
    server: &mut Server,
    session: &mut Session,
    control: &RunControl,
    deadline: Option<Instant>,
    sink: &mut EventSink<'_>,
) -> Result<(), AgentError> {
    loop {
        control.check(deadline)?;
        let line = match server.lines.recv_timeout(POLL) {
            Ok(line) => line.map_err(AgentError::Protocol)?,
            Err(RecvTimeoutError::Timeout) => {
                if server.child.has_exited()? {
                    server.child.kill_group();
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let step = session.decode(&line)?;
        for message in step.outgoing {
            server.send(message);
        }
        for event in step.events {
            control.check(deadline)?;
            sink(event).map_err(AgentError::Sink)?;
        }
        if let Some(result) = step.result {
            finish(server, control, deadline);
            return result.map_err(AgentError::Failed);
        }
    }

    let status = wait(&mut server.child, control, deadline)?;
    let stderr = server
        .diagnostics
        .recv_timeout(STDERR_WAIT)
        .unwrap_or_default();
    let detail = session.last_error().unwrap_or_else(|| stderr.trim());
    Err(AgentError::Failed(format!(
        "exited without a result ({status}) {detail}"
    )))
}

/// Closes the server's input and lets it exit before the guard acts.
fn finish(server: &mut Server, control: &RunControl, deadline: Option<Instant>) {
    server.input = None;
    let grace = Instant::now() + EXIT_GRACE;
    while Instant::now() < grace
        && control.check(deadline).is_ok()
        && matches!(server.child.has_exited(), Ok(false))
    {
        thread::sleep(POLL);
    }
}

/// Asks the server to stop the turn and briefly waits for it to do so.
fn interrupt(server: &Server, session: &mut Session) {
    let Some(message) = session.interrupt() else {
        return;
    };
    server.send(message);
    let grace = Instant::now() + INTERRUPT_GRACE;
    while let Some(left) = grace.checked_duration_since(Instant::now()) {
        let Ok(Ok(line)) = server.lines.recv_timeout(left) else {
            return;
        };
        if !matches!(session.decode(&line), Ok(step) if step.result.is_none()) {
            return;
        }
    }
}

fn wait(
    child: &mut ChildGuard,
    control: &RunControl,
    deadline: Option<Instant>,
) -> Result<ExitStatus, AgentError> {
    loop {
        if child.has_exited()? {
            return child
                .reap()
                .map_err(|error| AgentError::Failed(format!("could not wait: {error}")));
        }
        control.check(deadline)?;
        thread::sleep(POLL);
    }
}

/// Writes queued messages; dropping the sender closes the server's input.
fn write_messages(mut stdin: ChildStdin) -> Sender<Value> {
    let (sender, receiver) = mpsc::channel::<Value>();
    thread::spawn(move || {
        for message in receiver {
            let line = format!("{message}\n");
            if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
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
