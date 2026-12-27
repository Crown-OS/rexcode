//! Newline-delimited JSON framing with size limits and whole-message deadlines.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Largest request line, excluding the newline.
pub const MAX_REQUEST_BYTES: usize = 1 << 20;
/// Largest response line, excluding the newline. Replays can be long.
pub const MAX_RESPONSE_BYTES: usize = 64 << 20;

/// Encodes one message, including its terminating newline.
pub fn encode<Message: Serialize>(message: &Message, limit: usize) -> anyhow::Result<Vec<u8>> {
    let mut frame = serde_json::to_vec(message).context("cannot encode message")?;
    ensure!(frame.len() <= limit, "message exceeds {limit} bytes");
    frame.push(b'\n');
    Ok(frame)
}

/// Writes a whole frame. The timeout covers all of it, not each system call.
pub fn write_frame(stream: &mut UnixStream, frame: &[u8], timeout: Duration) -> anyhow::Result<()> {
    let deadline = Instant::now() + timeout;
    let mut pending = frame;
    while !pending.is_empty() {
        stream.set_write_timeout(Some(remaining(deadline)?))?;
        match stream.write(pending) {
            Ok(0) => bail!("connection closed while writing"),
            Ok(count) => pending = &pending[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(describe(error, "cannot write message")),
        }
    }
    Ok(())
}

/// Reads and decodes one line. Bytes after the newline are discarded.
pub fn read_message<Message: DeserializeOwned>(
    stream: &mut UnixStream,
    limit: usize,
    timeout: Duration,
) -> anyhow::Result<Message> {
    let deadline = Instant::now() + timeout;
    let mut line = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        stream.set_read_timeout(Some(remaining(deadline)?))?;
        let count = match stream.read(&mut chunk) {
            Ok(0) => bail!("connection closed before a complete message"),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(describe(error, "cannot read message")),
        };
        let received = &chunk[..count];
        let newline = received.iter().position(|byte| *byte == b'\n');
        line.extend_from_slice(&received[..newline.unwrap_or(count)]);
        ensure!(line.len() <= limit, "message exceeds {limit} bytes");
        if newline.is_some() {
            return serde_json::from_slice(&line).context("invalid message");
        }
    }
}

fn remaining(deadline: Instant) -> anyhow::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    ensure!(!left.is_zero(), "timed out");
    Ok(left)
}

fn describe(error: io::Error, action: &'static str) -> anyhow::Error {
    let timed_out = matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    );
    let cause = if timed_out {
        anyhow::anyhow!("timed out")
    } else {
        error.into()
    };
    cause.context(action)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(2);

    fn read_from(bytes: &[u8], limit: usize) -> anyhow::Result<String> {
        let (mut sender, mut receiver) = UnixStream::pair()?;
        sender.write_all(bytes)?;
        drop(sender);
        read_message(&mut receiver, limit, TIMEOUT)
    }

    #[test]
    fn frames_round_trip_unicode_and_embedded_newlines() -> anyhow::Result<()> {
        let text = "héllo\n世界".to_string();
        let frame = encode(&text, 64)?;
        assert_eq!(frame.iter().filter(|byte| **byte == b'\n').count(), 1);
        assert_eq!(read_from(&frame, 64)?, text);
        Ok(())
    }

    #[test]
    fn enforces_size_limits() {
        assert!(encode(&"long text", 4).is_err());
        assert!(read_from(b"\"long text\"\n", 4).is_err());
        assert!(read_from(b"\"long text\"", 4).is_err());
    }

    #[test]
    fn rejects_truncated_and_malformed_messages() {
        assert!(read_from(b"\"partial\"", 64).is_err());
        assert!(read_from(b"not json\n", 64).is_err());
    }

    #[test]
    fn silent_peer_times_out() -> anyhow::Result<()> {
        let (_sender, mut receiver) = UnixStream::pair()?;
        let result = read_message::<String>(&mut receiver, 64, Duration::from_millis(20));
        assert!(result.is_err());
        Ok(())
    }
}
