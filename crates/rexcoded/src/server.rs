//! Concurrent connection I/O in front of a single-threaded request handler.

use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::Duration;

use anyhow::Context;
use rexcode_cli::{peer, wire};
use rexcode_protocol::{Request, Response};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Time allowed to receive a whole request, and again to send a response.
    pub io_timeout: Duration,
    /// Connections beyond this count are closed immediately.
    pub max_connections: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            io_timeout: Duration::from_secs(10),
            max_connections: 32,
        }
    }
}

struct Job {
    request: Request,
    reply: mpsc::Sender<Response>,
}

/// Releases a connection slot when its thread ends, however it ends.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Runs `handle` on the calling thread, one request at a time, so that it need
/// not be `Send`. Returns only if connections can no longer be accepted.
pub fn serve<Handle>(
    listener: UnixListener,
    limits: Limits,
    mut handle: Handle,
) -> anyhow::Result<()>
where
    Handle: FnMut(Request) -> anyhow::Result<Response>,
{
    let (jobs, queue) = mpsc::sync_channel(limits.max_connections);
    thread::Builder::new()
        .name("accept".into())
        .spawn(move || accept(listener, limits, jobs))
        .context("cannot start the accept thread")?;
    for Job { request, reply } in queue {
        let response =
            handle(request).unwrap_or_else(|error| Response::Error(format!("{error:#}")));
        // The client may have disconnected; the request has still been handled.
        let _ = reply.send(response);
    }
    anyhow::bail!("the accept thread stopped")
}

fn accept(listener: UnixListener, limits: Limits, jobs: SyncSender<Job>) {
    let active = Arc::new(AtomicUsize::new(0));
    for connection in listener.incoming() {
        let stream = match connection {
            Ok(stream) => stream,
            Err(error) => {
                eprintln!("rexcoded: cannot accept a connection: {error}");
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        let occupied = active.fetch_add(1, Ordering::SeqCst);
        let slot = Slot(Arc::clone(&active));
        if occupied >= limits.max_connections {
            continue;
        }
        let jobs = jobs.clone();
        let spawned = thread::Builder::new()
            .name("connection".into())
            .spawn(move || {
                let _slot = slot;
                if let Err(error) = converse(stream, limits.io_timeout, &jobs) {
                    eprintln!("rexcoded: connection failed: {error:#}");
                }
            });
        if let Err(error) = spawned {
            eprintln!("rexcoded: cannot start a connection thread: {error}");
        }
    }
}

fn converse(
    mut stream: UnixStream,
    timeout: Duration,
    jobs: &SyncSender<Job>,
) -> anyhow::Result<()> {
    peer::ensure_same_user(&stream)?;
    let response = match wire::read_message(&mut stream, wire::MAX_REQUEST_BYTES, timeout) {
        Ok(request) => {
            let (reply, answer) = mpsc::channel();
            jobs.send(Job { request, reply })
                .ok()
                .context("the engine stopped")?;
            answer.recv().context("the engine stopped")?
        }
        Err(error) => Response::Error(format!("{error:#}")),
    };
    let frame = wire::encode(&response, wire::MAX_RESPONSE_BYTES).or_else(|error| {
        wire::encode(
            &Response::Error(format!("{error:#}")),
            wire::MAX_RESPONSE_BYTES,
        )
    })?;
    wire::write_frame(&mut stream, &frame, timeout)
}
