//! Newline-delimited JSON inside TLS, with whole-message deadlines.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use rexcode_cli::wire;
use rexcode_protocol::ProtocolVersion;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// First message from a client. A connection is bound to this one project.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    pub version: ProtocolVersion,
    pub project: String,
}

/// The host's answer to [`Hello`].
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Greeting {
    Ready,
    Denied,
}

/// A socket whose reads and writes all count against one deadline, so that a
/// peer cannot extend it by sending a byte at a time.
pub(crate) struct Timed {
    stream: TcpStream,
    deadline: Instant,
}

impl Timed {
    pub(crate) fn new(stream: TcpStream, timeout: Duration) -> Self {
        Self {
            stream,
            deadline: Instant::now() + timeout,
        }
    }

    pub(crate) fn allow(&mut self, timeout: Duration) {
        self.deadline = Instant::now() + timeout;
    }

    fn remaining(&self) -> io::Result<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(left)
    }
}

impl Read for Timed {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(buffer)
    }
}

impl Write for Timed {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

pub(crate) fn send<Message: Serialize>(
    stream: &mut impl Write,
    message: &Message,
    limit: usize,
) -> anyhow::Result<()> {
    let frame = wire::encode(message, limit)?;
    stream.write_all(&frame).context("cannot send message")?;
    stream.flush().context("cannot send message")
}

/// Reads one line. The exchange is strictly alternating, so bytes after the
/// newline are a protocol error.
pub(crate) fn receive<Message: DeserializeOwned>(
    stream: &mut impl Read,
    limit: usize,
) -> anyhow::Result<Message> {
    let mut line = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let count = match stream.read(&mut chunk) {
            Ok(0) => bail!("connection closed before a complete message"),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error).context("cannot receive message"),
        };
        let received = &chunk[..count];
        let newline = received.iter().position(|byte| *byte == b'\n');
        line.extend_from_slice(&received[..newline.unwrap_or(count)]);
        ensure!(line.len() <= limit, "message exceeds {limit} bytes");
        if let Some(end) = newline {
            ensure!(end + 1 == count, "unexpected data after a message");
            return serde_json::from_slice(&line).context("invalid message");
        }
    }
}
