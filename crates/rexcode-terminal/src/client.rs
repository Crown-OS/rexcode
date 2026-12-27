//! One request per connection to a [`crate::Server`].

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};

use crate::protocol::{Request, Response};
use crate::socket;

#[derive(Clone, Debug)]
pub struct Client {
    directory: PathBuf,
}

impl Client {
    /// `directory` is the server's runtime directory.
    pub fn new(directory: &Path) -> Self {
        Self {
            directory: directory.to_path_buf(),
        }
    }

    /// Sends one request. A server-side failure becomes an error.
    ///
    /// Requests are never retried, so input cannot be delivered twice.
    pub fn request(&self, request: &Request) -> anyhow::Result<Response> {
        let frame = socket::encode(request, socket::MAX_REQUEST_BYTES)?;
        socket::ensure_private(&self.directory)?;
        let mut stream = UnixStream::connect(socket::socket_path(&self.directory))
            .context("cannot connect; is `rexcode-terminal serve` running?")?;
        socket::ensure_same_user(&stream)?;
        socket::write_frame(&mut stream, &frame, socket::IO_TIMEOUT)?;
        // Long polls and terminations are answered late by design.
        let wait = match request {
            Request::Read { wait_ms, .. } => Duration::from_millis((*wait_ms).min(30_000)),
            Request::Kill { .. } | Request::Remove { .. } => Duration::from_secs(10),
            Request::Shutdown => Duration::from_secs(120),
            _ => Duration::ZERO,
        };
        match socket::read_message(
            &mut stream,
            socket::MAX_RESPONSE_BYTES,
            socket::IO_TIMEOUT + wait,
        )? {
            Response::Error(message) => bail!(message),
            response => Ok(response),
        }
    }
}
