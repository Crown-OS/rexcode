//! Nonblocking, single-threaded pipe IO with a deadline on every wait.
//!
//! The server leads its own process group, which is killed when the transport
//! is dropped.

use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{Errno, ioctl_fionbio};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

use crate::Error;

const CHUNK: usize = 16 * 1024;
const STDERR_TAIL_BYTES: usize = 4096;
const EXIT_GRACE: Duration = Duration::from_millis(500);
const EXIT_POLL: Duration = Duration::from_millis(10);

pub(crate) struct Transport {
    child: Child,
    group: Pid,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    inbox: Vec<u8>,
    /// Prefix of `inbox` known to hold no newline.
    scanned: usize,
    tail: Vec<u8>,
    max_message: usize,
    received: usize,
}

impl Transport {
    pub(crate) fn spawn(mut command: Command, max_message: usize) -> Result<Self, Error> {
        let mut child = command
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(Error::Spawn)?;
        let transport = Self {
            group: Pid::from_child(&child),
            stdin: child.stdin.take(),
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
            child,
            inbox: Vec::new(),
            scanned: 0,
            tail: Vec::new(),
            max_message,
            received: 0,
        };
        // Constructed first, so that a failure here still stops the child.
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (&transport.stdin, &transport.stdout, &transport.stderr)
        else {
            return Err(Error::Protocol("server pipes unavailable"));
        };
        ioctl_fionbio(stdin, true)
            .and_then(|()| ioctl_fionbio(stdout, true))
            .and_then(|()| ioctl_fionbio(stderr, true))
            .map_err(|error| Error::Io(error.into()))?;
        Ok(transport)
    }

    /// Total bytes of the messages received so far.
    pub(crate) fn received(&self) -> usize {
        self.received
    }

    /// Writes one newline-terminated message.
    pub(crate) fn send(&mut self, message: &[u8], deadline: Instant) -> Result<(), Error> {
        let mut sent = 0;
        while sent < message.len() {
            if Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
            let Some(stdin) = self.stdin.as_mut() else {
                return Err(self.closed());
            };
            match stdin.write(&message[sent..]) {
                Ok(0) => return Err(self.closed()),
                Ok(count) => sent += count,
                Err(error) => match error.kind() {
                    ErrorKind::WouldBlock => self.wait(deadline, true)?,
                    ErrorKind::Interrupted => {}
                    ErrorKind::BrokenPipe => return Err(self.closed()),
                    _ => return Err(Error::Io(error)),
                },
            }
        }
        Ok(())
    }

    /// Reads one message, without its newline.
    pub(crate) fn receive(&mut self, deadline: Instant) -> Result<Vec<u8>, Error> {
        loop {
            let newline = self.inbox[self.scanned..]
                .iter()
                .position(|&byte| byte == b'\n')
                .map(|offset| self.scanned + offset);
            let length = newline.unwrap_or(self.inbox.len());
            if length > self.max_message {
                return Err(Error::TooLarge);
            }
            if let Some(end) = newline {
                let rest = self.inbox.split_off(end + 1);
                let mut line = std::mem::replace(&mut self.inbox, rest);
                line.pop();
                self.scanned = 0;
                self.received = self.received.saturating_add(line.len());
                return Ok(line);
            }
            self.scanned = length;
            if self.stdout.is_none() {
                return Err(self.closed());
            }
            self.wait(deadline, false)?;
        }
    }

    /// Waits for pipe activity, then collects whatever output is ready.
    fn wait(&mut self, deadline: Instant, writing: bool) -> Result<(), Error> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Error::Timeout);
        }
        let timeout = Timespec::try_from(remaining).map_err(|_| Error::Timeout)?;
        // Output is also drained while writing, so neither side can deadlock.
        let room = self.inbox.len() <= self.max_message;

        let mut pipes = Vec::with_capacity(3);
        if let (true, Some(stdin)) = (writing, &self.stdin) {
            pipes.push(PollFd::new(stdin, PollFlags::OUT));
        }
        if let (true, Some(stdout)) = (room, &self.stdout) {
            pipes.push(PollFd::new(stdout, PollFlags::IN));
        }
        if let Some(stderr) = &self.stderr {
            pipes.push(PollFd::new(stderr, PollFlags::IN));
        }
        match poll(&mut pipes, Some(&timeout)) {
            Ok(0) => return Err(Error::Timeout),
            Ok(_) => {}
            Err(Errno::INTR) => return Ok(()),
            Err(error) => return Err(Error::Io(error.into())),
        }
        drop(pipes);

        if room {
            read_ready(&mut self.stdout, &mut self.inbox).map_err(Error::Io)?;
        }
        self.read_stderr();
        Ok(())
    }

    fn read_stderr(&mut self) {
        if read_ready(&mut self.stderr, &mut self.tail).is_err() {
            // Diagnostics are optional; stop polling a failed pipe.
            self.stderr = None;
        }
        let excess = self.tail.len().saturating_sub(STDERR_TAIL_BYTES);
        self.tail.drain(..excess);
    }

    fn closed(&mut self) -> Error {
        // Bounded, in case a descendant keeps writing.
        for _ in 0..16 {
            self.read_stderr();
        }
        Error::Closed {
            stderr: String::from_utf8_lossy(&self.tail).trim().to_owned(),
        }
    }

    fn has_exited(&self) -> bool {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        // An error means there is nothing left worth waiting for.
        !matches!(waitid(WaitId::Pid(self.group), options), Ok(None))
    }
}

/// Appends one chunk if available, and drops the pipe at end of file.
fn read_ready(pipe: &mut Option<impl Read>, into: &mut Vec<u8>) -> io::Result<()> {
    let Some(reader) = pipe else {
        return Ok(());
    };
    let mut chunk = [0; CHUNK];
    match reader.read(&mut chunk) {
        Ok(0) => *pipe = None,
        Ok(count) => into.extend_from_slice(&chunk[..count]),
        Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
        Err(error) => return Err(error),
    }
    Ok(())
}

impl Drop for Transport {
    fn drop(&mut self) {
        // End of input asks the server to exit on its own.
        self.stdin = None;
        let grace = Instant::now() + EXIT_GRACE;
        while !self.has_exited() && Instant::now() < grace {
            thread::sleep(EXIT_POLL);
        }
        // The child is still unreaped, so its group ID cannot have been reused.
        // Failures are harmless here, and a destructor cannot report them.
        let _ = kill_process_group(self.group, Signal::KILL);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
