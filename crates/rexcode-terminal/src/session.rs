//! One program running in one PTY.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};

use crate::protocol::{Chunk, Exit, MAX_INPUT_BYTES, SessionInfo, Size, Snapshot, SpawnSpec};
use crate::replay::Replay;
use crate::screen::Screen;

const MAX_CHUNK_BYTES: usize = 256 << 10;
const MAX_WAIT: Duration = Duration::from_secs(30);
/// Pending input writes before further input is refused.
const INPUT_QUEUE: usize = 64;
/// Time processes get to act on a hangup before being killed.
const HANGUP_GRACE: Duration = Duration::from_millis(500);
const KILL_GRACE: Duration = Duration::from_secs(2);
/// How long after its last read an attached client still answers queries.
const ATTACH_GRACE: Duration = Duration::from_millis(500);

struct State {
    replay: Replay,
    screen: Screen,
    exit: Option<Exit>,
    closed: bool,
    epoch: u64,
    attached_until: Option<Instant>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until `ready` holds or `timeout` passes.
    fn wait_until(
        &self,
        timeout: Duration,
        mut ready: impl FnMut(&State) -> bool,
    ) -> MutexGuard<'_, State> {
        self.changed
            .wait_timeout_while(self.lock(), timeout, |state| !ready(state))
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }
}

/// A running or finished program. Dropping it ends its processes.
pub struct Session {
    id: String,
    command: Vec<String>,
    cwd: PathBuf,
    /// Also the session ID of every process started inside the PTY. It stays
    /// reserved until the child is reaped on drop.
    leader: Pid,
    shared: Arc<Shared>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    input: SyncSender<Vec<u8>>,
    child: Box<dyn Child + Send + Sync>,
}

impl Session {
    pub(crate) fn spawn(id: String, spec: SpawnSpec, replay_bytes: usize) -> anyhow::Result<Self> {
        let size = spec.size.validate()?;
        let (program, arguments) = spec.command.split_first().context("no command given")?;
        ensure!(
            spec.cwd.is_absolute() && spec.cwd.is_dir(),
            "{} is not an absolute directory path",
            spec.cwd.display()
        );
        let pair = native_pty_system().openpty(pty_size(size))?;
        // Everything fallible happens before the child exists.
        let reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let mut builder = CommandBuilder::new(program);
        builder.args(arguments);
        builder.cwd(&spec.cwd);
        builder.env("TERM", "xterm-256color");
        for (name, value) in &spec.env {
            builder.env(name, value);
        }
        let mut child = pair
            .slave
            .spawn_command(builder)
            .with_context(|| format!("cannot start {program}"))?;
        // Holding the slave open would hide the end of output.
        drop(pair.slave);
        let Some(leader) = child
            .process_id()
            .and_then(|pid| i32::try_from(pid).ok())
            .and_then(Pid::from_raw)
        else {
            let _ = child.kill();
            let _ = child.wait();
            bail!("the new process has no ID");
        };

        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                replay: Replay::new(replay_bytes),
                screen: Screen::new(size),
                exit: None,
                closed: false,
                epoch: 0,
                attached_until: None,
            }),
            changed: Condvar::new(),
        });
        let (input, queue) = mpsc::sync_channel::<Vec<u8>>(INPUT_QUEUE);
        let session = Self {
            id,
            command: spec.command,
            cwd: spec.cwd,
            leader,
            shared: Arc::clone(&shared),
            master: Mutex::new(pair.master),
            input: input.clone(),
            child,
        };
        // Writes can block, so they never happen while another lock is held.
        thread::Builder::new()
            .name("pty-input".into())
            .spawn(move || write_input(writer, queue))?;
        let output = Arc::clone(&shared);
        thread::Builder::new()
            .name("pty-output".into())
            .spawn(move || read_output(reader, &output, &input))?;
        thread::Builder::new()
            .name("pty-wait".into())
            .spawn(move || watch_exit(leader, &shared))?;
        Ok(session)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn info(&self) -> SessionInfo {
        let state = self.shared.lock();
        SessionInfo {
            id: self.id.clone(),
            command: self.command.clone(),
            cwd: self.cwd.clone(),
            pid: self.leader.as_raw_nonzero().get(),
            size: state.screen.size(),
            exit: state.exit,
            start: state.replay.start(),
            end: state.replay.end(),
            epoch: state.epoch,
        }
    }

    /// Queues bytes for the program without blocking.
    pub fn input(&self, data: &[u8]) -> anyhow::Result<()> {
        ensure!(
            data.len() <= MAX_INPUT_BYTES,
            "input exceeds {MAX_INPUT_BYTES} bytes"
        );
        ensure!(!self.shared.lock().closed, "the session has ended");
        match self.input.try_send(data.to_vec()) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => bail!("the program is not reading its input"),
            Err(TrySendError::Disconnected(_)) => bail!("the session no longer accepts input"),
        }
    }

    pub fn resize(&self, size: Size) -> anyhow::Result<()> {
        let size = size.validate()?;
        // Holding the state lock orders the resize against incoming output.
        let mut state = self.shared.lock();
        self.master
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .resize(pty_size(size))?;
        state.screen.resize(size);
        Ok(())
    }

    /// Returns output from `from`, waiting up to `wait` if there is none yet.
    pub fn read(&self, from: u64, wait: Duration, attached: Option<u64>) -> anyhow::Result<Chunk> {
        let wait = wait.min(MAX_WAIT);
        let epoch = {
            let mut state = self.shared.lock();
            if attached == Some(state.epoch) {
                state.attached_until = Some(Instant::now() + wait + ATTACH_GRACE);
            }
            state.epoch
        };
        let state = self.shared.wait_until(wait, |state| {
            state.replay.end() != from
                || state.epoch != epoch
                || (state.exit.is_some() && state.closed)
        });
        let (offset, data) = state.replay.read(from, MAX_CHUNK_BYTES)?;
        Ok(Chunk {
            offset,
            data,
            truncated: offset > from,
            exit: state.exit,
            closed: state.closed,
            epoch: state.epoch,
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut state = self.shared.lock();
        let (lines, cursor_row, cursor_col) = state.screen.contents();
        Snapshot {
            size: state.screen.size(),
            lines,
            cursor_row,
            cursor_col,
            offset: state.replay.end(),
            epoch: state.epoch,
        }
    }

    /// Tells attached clients to detach. The program keeps running.
    pub fn detach(&self) {
        let mut state = self.shared.lock();
        state.epoch += 1;
        state.attached_until = None;
        self.shared.changed.notify_all();
    }

    /// Hangs up every process in the PTY's session, then kills any that remain.
    ///
    /// A process that starts its own session is no longer tracked.
    pub fn terminate(&self) -> anyhow::Result<()> {
        for process in members(self.leader)? {
            // Each may exit on its own before the signal arrives.
            let _ = rustix::process::kill_process(process, Signal::HUP);
            let _ = rustix::process::kill_process(process, Signal::CONT);
        }
        let hangup_deadline = Instant::now() + HANGUP_GRACE;
        while !members(self.leader)?.is_empty() && Instant::now() < hangup_deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let kill_deadline = Instant::now() + KILL_GRACE;
        loop {
            let remaining = members(self.leader)?;
            if remaining.is_empty() {
                break;
            }
            ensure!(Instant::now() < kill_deadline, "processes did not exit");
            for process in remaining {
                let _ = rustix::process::kill_process(process, Signal::KILL);
            }
            thread::sleep(Duration::from_millis(10));
        }
        // Report the exit status to the caller's next request.
        let state = self
            .shared
            .wait_until(KILL_GRACE, |state| state.exit.is_some());
        ensure!(state.exit.is_some(), "the process did not exit");
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Err(error) = self.terminate() {
            eprintln!("rexcode-terminal: session {}: {error:#}", self.id);
        }
        // Never block on a process stuck in the kernel.
        let _ = self.child.try_wait();
    }
}

fn pty_size(size: Size) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn write_input(mut writer: Box<dyn Write + Send>, queue: mpsc::Receiver<Vec<u8>>) {
    for data in queue {
        if writer
            .write_all(&data)
            .and_then(|()| writer.flush())
            .is_err()
        {
            break;
        }
    }
}

fn read_output(mut reader: Box<dyn Read + Send>, shared: &Shared, input: &SyncSender<Vec<u8>>) {
    let mut buffer = [0; 8192];
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            // Linux reports EIO once every process has closed the PTY.
            Err(_) => break,
        };
        let mut state = shared.lock();
        state.replay.push(&buffer[..count]);
        let reply = state.screen.advance(&buffer[..count]);
        let answered_elsewhere = state
            .attached_until
            .is_some_and(|until| until > Instant::now());
        shared.changed.notify_all();
        drop(state);
        if !reply.is_empty() && !answered_elsewhere {
            // Dropping a reply is better than stalling output.
            let _ = input.try_send(reply);
        }
    }
    shared.lock().closed = true;
    shared.changed.notify_all();
}

/// Records the exit status without reaping, so the leader's ID is not reused.
fn watch_exit(leader: Pid, shared: &Shared) {
    let exit = loop {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
        match rustix::process::waitid(WaitId::Pid(leader), options) {
            Ok(Some(status)) => {
                break Exit {
                    code: status.exit_status(),
                    signal: status.terminating_signal(),
                };
            }
            Ok(None) => {}
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => {
                eprintln!("rexcode-terminal: cannot wait for a process: {error}");
                break Exit {
                    code: None,
                    signal: None,
                };
            }
        }
    };
    shared.lock().exit = Some(exit);
    shared.changed.notify_all();
}

/// Live processes whose session ID is `leader`.
fn members(leader: Pid) -> anyhow::Result<Vec<Pid>> {
    let leader = leader.as_raw_nonzero().get();
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").context("cannot list processes")? {
        let entry = entry.context("cannot list processes")?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
        else {
            continue;
        };
        // The process may have exited since it was listed.
        let Ok(stat) = std::fs::read(entry.path().join("stat")) else {
            continue;
        };
        if live_session(&String::from_utf8_lossy(&stat)) == Some(leader) {
            found.extend(Pid::from_raw(pid));
        }
    }
    Ok(found)
}

/// The session ID in a `/proc/<pid>/stat` line, unless the process is dead.
fn live_session(stat: &str) -> Option<i32> {
    // The command name may contain spaces and parentheses.
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_ascii_whitespace();
    if matches!(fields.next()?, "Z" | "X") {
        return None;
    }
    // Skip the parent and process group IDs.
    fields.nth(2)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_process_status() {
        assert_eq!(live_session("7 (a) b) c) S 1 7 5 0"), Some(5));
        assert_eq!(live_session("7 (sh) Z 1 7 5 0"), None);
        assert_eq!(live_session("garbage"), None);
    }
}
