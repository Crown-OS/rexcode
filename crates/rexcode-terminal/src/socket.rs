//! Private socket location, same-user checks and message framing.

use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub(crate) const MAX_REQUEST_BYTES: usize = 1 << 20;
pub(crate) const MAX_RESPONSE_BYTES: usize = 16 << 20;
pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// `$XDG_RUNTIME_DIR/rexcode`. There is no fallback to a shared directory.
pub fn runtime_dir() -> anyhow::Result<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("rexcode"))
        .context("XDG_RUNTIME_DIR must be set to an absolute path")
}

pub fn socket_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("terminal.sock")
}

/// Fails unless `directory` is a real directory only this user can access.
pub(crate) fn ensure_private(directory: &Path) -> anyhow::Result<()> {
    let metadata = std::fs::symlink_metadata(directory)
        .with_context(|| format!("cannot inspect {}", directory.display()))?;
    ensure!(
        metadata.is_dir()
            && metadata.uid() == rustix::process::geteuid().as_raw()
            && metadata.mode() & 0o077 == 0,
        "{} is not a private directory owned by this user",
        directory.display()
    );
    Ok(())
}

pub(crate) fn ensure_same_user(stream: &UnixStream) -> anyhow::Result<()> {
    let credentials = rustix::net::sockopt::socket_peercred(stream)
        .context("cannot read socket peer credentials")?;
    ensure!(
        credentials.uid == rustix::process::geteuid(),
        "socket peer belongs to another user"
    );
    Ok(())
}

pub(crate) fn encode<Message: Serialize>(
    message: &Message,
    limit: usize,
) -> anyhow::Result<Vec<u8>> {
    let mut frame = serde_json::to_vec(message).context("cannot encode message")?;
    ensure!(frame.len() <= limit, "message exceeds {limit} bytes");
    frame.push(b'\n');
    Ok(frame)
}

/// Writes a whole frame. The timeout covers all of it, not each system call.
pub(crate) fn write_frame(
    stream: &mut UnixStream,
    frame: &[u8],
    timeout: Duration,
) -> anyhow::Result<()> {
    let deadline = Instant::now() + timeout;
    let mut pending = frame;
    while !pending.is_empty() {
        stream.set_write_timeout(Some(remaining(deadline)?))?;
        match stream.write(pending) {
            Ok(0) => bail!("connection closed while writing"),
            Ok(count) => pending = &pending[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error).context("cannot write message"),
        }
    }
    Ok(())
}

/// Reads and decodes one line within `timeout`.
pub(crate) fn read_message<Message: DeserializeOwned>(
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
            Err(error) => return Err(error).context("cannot read message"),
        };
        let newline = chunk[..count].iter().position(|byte| *byte == b'\n');
        line.extend_from_slice(&chunk[..newline.unwrap_or(count)]);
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
