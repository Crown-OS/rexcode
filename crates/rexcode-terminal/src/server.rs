//! Serves a [`Manager`] on a private Unix socket, one thread per connection.

use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, ensure};

use crate::manager::Manager;
use crate::protocol::{Request, Response};
use crate::socket;

const MAX_CONNECTIONS: usize = 64;

struct Shared {
    manager: Manager,
    socket: PathBuf,
    stopping: AtomicBool,
    connections: AtomicUsize,
}

/// Releases a connection slot when its thread ends, however it ends.
struct Slot(Arc<Shared>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct Server {
    listener: UnixListener,
    shared: Arc<Shared>,
    _lock: File,
}

impl Server {
    /// Takes the exclusive lock in `directory` and listens there.
    pub fn bind(directory: &Path, manager: Manager) -> anyhow::Result<Self> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)
            .with_context(|| format!("cannot create {}", directory.display()))?;
        socket::ensure_private(directory)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(directory.join("terminal.lock"))
            .context("cannot open the lock file")?;
        lock.try_lock()
            .context("cannot lock; is a terminal server already running?")?;

        let path = socket::socket_path(directory);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) => {
                ensure!(
                    metadata.file_type().is_socket(),
                    "{} exists and is not a socket",
                    path.display()
                );
                std::fs::remove_file(&path).context("cannot remove the stale socket")?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("cannot inspect the socket path"),
        }
        let listener = UnixListener::bind(&path)
            .with_context(|| format!("cannot listen on {}", path.display()))?;
        std::fs::set_permissions(&path, Permissions::from_mode(0o600))?;
        Ok(Self {
            listener,
            shared: Arc::new(Shared {
                manager,
                socket: path,
                stopping: AtomicBool::new(false),
                connections: AtomicUsize::new(0),
            }),
            _lock: lock,
        })
    }

    /// Runs until a client requests shutdown, which ends every session.
    pub fn serve(self) -> anyhow::Result<()> {
        for connection in self.listener.incoming() {
            if self.shared.stopping.load(Ordering::SeqCst) {
                break;
            }
            let stream = match connection {
                Ok(stream) => stream,
                Err(error) => {
                    eprintln!("rexcode-terminal: cannot accept a connection: {error}");
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
            };
            let occupied = self.shared.connections.fetch_add(1, Ordering::SeqCst);
            let slot = Slot(Arc::clone(&self.shared));
            if occupied >= MAX_CONNECTIONS {
                continue;
            }
            let spawned = thread::Builder::new()
                .name("connection".into())
                .spawn(move || {
                    // Take the whole guard so the slot lasts as long as the thread.
                    let slot = slot;
                    if let Err(error) = converse(stream, &slot.0) {
                        eprintln!("rexcode-terminal: connection failed: {error:#}");
                    }
                });
            if let Err(error) = spawned {
                eprintln!("rexcode-terminal: cannot start a connection thread: {error}");
            }
        }
        std::fs::remove_file(&self.shared.socket).context("cannot remove the socket")
    }
}

fn converse(mut stream: UnixStream, shared: &Shared) -> anyhow::Result<()> {
    socket::ensure_same_user(&stream)?;
    let mut shutting_down = false;
    let response = socket::read_message(&mut stream, socket::MAX_REQUEST_BYTES, socket::IO_TIMEOUT)
        .and_then(|request: Request| {
            shutting_down = matches!(request, Request::Shutdown);
            handle(&shared.manager, request)
        })
        .unwrap_or_else(|error| Response::Error(format!("{error:#}")));
    let sent = socket::encode(&response, socket::MAX_RESPONSE_BYTES)
        .and_then(|frame| socket::write_frame(&mut stream, &frame, socket::IO_TIMEOUT));
    // Stop even if the requesting client has already gone.
    if shutting_down {
        shared.stopping.store(true, Ordering::SeqCst);
        // Wakes the accept loop.
        UnixStream::connect(&shared.socket).context("cannot wake the server")?;
    }
    sent
}

fn handle(manager: &Manager, request: Request) -> anyhow::Result<Response> {
    Ok(match request {
        Request::Spawn { spec } => Response::Session(manager.spawn(spec)?.info()),
        Request::List => Response::Sessions(manager.list()),
        Request::Info { id } => Response::Session(manager.session(&id)?.info()),
        Request::Input { id, data } => {
            manager.session(&id)?.input(&data)?;
            Response::Done
        }
        Request::Resize { id, size } => {
            manager.session(&id)?.resize(size)?;
            Response::Done
        }
        Request::Read {
            id,
            from,
            wait_ms,
            attached,
        } => Response::Output(manager.session(&id)?.read(
            from,
            Duration::from_millis(wait_ms),
            attached,
        )?),
        Request::Snapshot { id } => Response::Screen(manager.session(&id)?.snapshot()),
        Request::Detach { id } => {
            manager.session(&id)?.detach();
            Response::Done
        }
        Request::Kill { id } => {
            manager.session(&id)?.terminate()?;
            Response::Done
        }
        Request::Remove { id } => {
            manager.remove(&id)?;
            Response::Done
        }
        Request::Shutdown => {
            manager.shutdown();
            Response::Done
        }
    })
}
