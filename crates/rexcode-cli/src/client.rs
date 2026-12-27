use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use rexcode_protocol::{Request, Response};

use crate::{paths, peer, wire};

const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a client waits for the daemon to answer by default.
pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(300);

/// Blocking daemon client. It opens one connection per request.
///
/// A failed [`Client::send`] does not show whether the daemon recorded a
/// command. Retry with the identical request so that it is applied once.
#[derive(Clone, Debug)]
pub struct Client {
    socket: PathBuf,
    response_timeout: Duration,
}

impl Client {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            response_timeout: RESPONSE_TIMEOUT,
        }
    }

    pub fn from_environment() -> anyhow::Result<Self> {
        let runtime = paths::runtime_dir(&paths::process_environment)?;
        Ok(Self::new(paths::socket_path(&runtime)))
    }

    pub fn with_response_timeout(mut self, timeout: Duration) -> Self {
        self.response_timeout = timeout;
        self
    }

    /// Sends one request. A [`Response::Error`] is returned as a response.
    pub fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let frame = wire::encode(request, wire::MAX_REQUEST_BYTES)?;
        let mut stream = UnixStream::connect(&self.socket).with_context(|| {
            format!(
                "cannot connect to rexcoded at {}; is it running?",
                self.socket.display()
            )
        })?;
        peer::ensure_same_user(&stream)?;
        wire::write_frame(&mut stream, &frame, WRITE_TIMEOUT)?;
        wire::read_message(&mut stream, wire::MAX_RESPONSE_BYTES, self.response_timeout)
    }
}
