//! Per-call approval at the controlling terminal.

use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::termios::{QueueSelector, tcflush};
use serde_json::Value;

use crate::{CallRequest, Decision, printable};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_DESCRIPTION_CHARS: usize = 500;

/// Asks at `/dev/tty`, so that piped input can never approve a call.
/// Fails when there is no terminal.
pub fn approve(request: &CallRequest<'_>) -> io::Result<Decision> {
    let mut tty = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
    // Input typed before the question was shown must not answer it.
    tcflush(&tty, QueueSelector::IFlush)?;
    confirm(&mut tty, request, ANSWER_TIMEOUT)
}

/// Shows the call and accepts only a complete `y` or `yes` line in time.
pub fn confirm(
    channel: &mut (impl Read + Write + AsFd),
    request: &CallRequest<'_>,
    timeout: Duration,
) -> io::Result<Decision> {
    let arguments = Value::Object(request.arguments.clone()).to_string();
    let description: String = request
        .tool
        .description()
        .unwrap_or("(none)")
        .chars()
        .take(MAX_DESCRIPTION_CHARS)
        .collect();
    write!(
        channel,
        "MCP tool call\n  server: {}\n  tool: {}\n  description (from server): {}\n  \
         arguments: {}\nApprove this call? [y/N] ",
        printable(request.server),
        printable(request.tool.name()),
        printable(&description),
        printable(&arguments),
    )?;
    channel.flush()?;

    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let wait = Timespec::try_from(remaining).map_err(|_| ErrorKind::InvalidInput)?;
        match poll(&mut [PollFd::new(&*channel, PollFlags::IN)], Some(&wait)) {
            Ok(0) => {
                writeln!(channel, "\nNo answer; denied.")?;
                return Ok(Decision::Deny);
            }
            Ok(_) => break,
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
    // A terminal in canonical mode delivers one line per read.
    let mut answer = [0; 16];
    let count = channel.read(&mut answer)?;
    Ok(match &answer[..count] {
        b"y\n" | b"yes\n" => Decision::Approve,
        _ => Decision::Deny,
    })
}
