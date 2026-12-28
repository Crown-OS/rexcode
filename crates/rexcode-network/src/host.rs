//! The listening side: authenticates peers and proxies their authorized
//! requests to the local daemon.

use std::collections::HashMap;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use rexcode_cli::{Client, request, wire};
use rexcode_protocol::{Command, ConversationId, Replay, Request, Response, Sequence};
use rustls::pki_types::CertificateDer;
use rustls::{ServerConnection, StreamOwned};

use crate::transport::{self, Greeting, Hello, IO_TIMEOUT, Timed};
use crate::{GrantStore, Identity, address, tls};

const MAX_CONNECTIONS: usize = 32;
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const ACCEPT_INTERVAL: Duration = Duration::from_millis(20);
/// Longest delay before a revocation closes an idle connection.
const REVOCATION_INTERVAL: Duration = Duration::from_millis(200);
const LOCAL_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_HELLO_BYTES: usize = 1024;
const UNAVAILABLE: &str = "conversation is not available to this project";
const FAILED: &str = "the host could not complete the request";

pub struct HostConfig {
    /// A specific address accepted by [`address::check`].
    pub listen: SocketAddr,
    pub identity: Identity,
    pub grants: GrantStore,
    /// The local daemon.
    pub local: Client,
}

struct Live {
    socket: TcpStream,
    /// Set once the peer has been granted a project.
    grant: Option<(CertificateDer<'static>, String)>,
}

struct Shared {
    identity: Identity,
    grants: GrantStore,
    local: Client,
    live: Mutex<HashMap<u64, Live>>,
    /// Serializes conversation claims.
    creating: Mutex<()>,
}

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A running listener. Dropping it closes the listener and every connection.
pub struct Host {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Host {
    pub fn start(config: HostConfig) -> anyhow::Result<Self> {
        address::check(config.listen)?;
        config.identity.validate()?;
        config.grants.load()?.certificates()?;
        let listener = TcpListener::bind(config.listen)
            .with_context(|| format!("cannot listen on {}", config.listen))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let shared = Arc::new(Shared {
            identity: config.identity,
            grants: config.grants,
            local: config.local.with_response_timeout(LOCAL_TIMEOUT),
            live: Mutex::new(HashMap::new()),
            creating: Mutex::new(()),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("network-host".into())
            .spawn(move || listen(&listener, &shared, &stopped))?;
        Ok(Self {
            address,
            stop,
            worker: Some(worker),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Blocks for as long as the listener runs.
    pub fn wait(mut self) -> anyhow::Result<()> {
        if let Some(worker) = self.worker.take() {
            ensure!(worker.join().is_ok(), "the network listener failed");
        }
        Ok(())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn listen(listener: &TcpListener, shared: &Arc<Shared>, stop: &AtomicBool) {
    let mut next_id = 0_u64;
    let mut checked = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        if checked.elapsed() >= REVOCATION_INTERVAL {
            close_revoked(shared);
            checked = Instant::now();
        }
        match listener.accept() {
            Ok((stream, _)) => {
                next_id += 1;
                if let Err(error) = admit(shared, next_id, stream) {
                    eprintln!("rexcode-network: cannot serve a connection: {error:#}");
                }
            }
            Err(_) => thread::sleep(ACCEPT_INTERVAL),
        }
    }
    for live in guard(&shared.live).values() {
        let _ = live.socket.shutdown(Shutdown::Both);
    }
}

/// Fails closed: an unreadable grants file revokes everything.
fn close_revoked(shared: &Shared) {
    let grants = shared.grants.load();
    for live in guard(&shared.live).values() {
        let Some((certificate, project)) = &live.grant else {
            continue;
        };
        if !grants
            .as_ref()
            .is_ok_and(|grants| grants.allows(certificate, project))
        {
            let _ = live.socket.shutdown(Shutdown::Both);
        }
    }
}

/// Removes a connection when its thread ends, however it ends.
struct Registration {
    shared: Arc<Shared>,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        guard(&self.shared.live).remove(&self.id);
    }
}

fn admit(shared: &Arc<Shared>, id: u64, stream: TcpStream) -> anyhow::Result<()> {
    stream.set_nonblocking(false)?;
    {
        let mut live = guard(&shared.live);
        if live.len() >= MAX_CONNECTIONS {
            return Ok(());
        }
        let socket = stream.try_clone()?;
        live.insert(
            id,
            Live {
                socket,
                grant: None,
            },
        );
    }
    let registration = Registration {
        shared: Arc::clone(shared),
        id,
    };
    thread::Builder::new()
        .name("network-peer".into())
        .spawn(move || {
            if let Err(error) = converse(&registration, stream) {
                eprintln!("rexcode-network: connection ended: {error:#}");
            }
        })?;
    Ok(())
}

fn converse(registration: &Registration, stream: TcpStream) -> anyhow::Result<()> {
    let shared = &registration.shared;
    let config = tls::server_config(&shared.identity, shared.grants.load()?.certificates()?)?;
    let mut connection = ServerConnection::new(config)?;
    let mut socket = Timed::new(stream, IO_TIMEOUT);
    while connection.is_handshaking() {
        connection
            .complete_io(&mut socket)
            .context("TLS handshake failed")?;
    }
    let certificate = connection
        .peer_certificates()
        .and_then(<[_]>::first)
        .context("peer sent no certificate")?
        .clone()
        .into_owned();
    let mut stream = StreamOwned::new(connection, socket);

    let hello: Hello = transport::receive(&mut stream, MAX_HELLO_BYTES)?;
    hello.version.check()?;
    let project = hello.project;
    let allowed =
        || -> anyhow::Result<bool> { Ok(shared.grants.load()?.allows(&certificate, &project)) };
    if !allowed()? {
        transport::send(&mut stream, &Greeting::Denied, MAX_HELLO_BYTES)?;
        stream.conn.send_close_notify();
        let _ = std::io::Write::flush(&mut stream);
        return Ok(());
    }
    if let Some(live) = guard(&shared.live).get_mut(&registration.id) {
        live.grant = Some((certificate.clone(), project.clone()));
    }
    transport::send(&mut stream, &Greeting::Ready, MAX_HELLO_BYTES)?;

    loop {
        stream.sock.allow(IDLE_TIMEOUT);
        let request: Request = transport::receive(&mut stream, wire::MAX_REQUEST_BYTES)?;
        ensure!(allowed()?, "grant revoked");
        let response = proxy(shared, &project, request).unwrap_or_else(|error| {
            // Local details, such as paths, stay on the host.
            eprintln!("rexcode-network: request failed: {error:#}");
            Response::Error(FAILED.into())
        });
        // Do not disclose a result if the grant was revoked meanwhile.
        ensure!(allowed()?, "grant revoked");
        stream.sock.allow(IO_TIMEOUT);
        transport::send(&mut stream, &response, wire::MAX_RESPONSE_BYTES)?;
    }
}

fn proxy(shared: &Shared, project: &str, request: Request) -> anyhow::Result<Response> {
    let permitted = match &request {
        Request::Subscribe {
            version,
            conversation,
            ..
        } => {
            version.check()?;
            belongs(shared, *conversation, project)?
        }
        Request::Submit(envelope) => {
            envelope.version.check()?;
            match envelope.command {
                Command::CreateBoundConversation { .. } => {
                    return Ok(Response::Error(
                        "remote provider selection is not supported".into(),
                    ));
                }
                Command::CreateConversation { .. } => {
                    claim(shared, envelope.conversation, project)?
                }
                Command::SendMessage { .. } => belongs(shared, envelope.conversation, project)?,
                // Not part of remote access yet.
                Command::ContinueFork { .. } => {
                    return Ok(Response::Error("remote fork is not supported".into()));
                }
                Command::Interrupt { .. } => {
                    return Ok(Response::Error("remote interrupt is not supported".into()));
                }
            }
        }
    };
    if !permitted {
        return Ok(Response::Error(UNAVAILABLE.into()));
    }
    Ok(match shared.local.send(&request)? {
        Response::Error(error) => {
            eprintln!("rexcode-network: the daemon rejected a request: {error}");
            Response::Error(FAILED.into())
        }
        response => response,
    })
}

fn belongs(shared: &Shared, conversation: ConversationId, project: &str) -> anyhow::Result<bool> {
    let grants = shared.grants.load()?;
    Ok(grants
        .conversations
        .get(&conversation)
        .is_some_and(|owner| owner == project))
}

/// Binds a new conversation to `project`. An existing local conversation is
/// never claimed: a peer naming its ID must not gain access to it.
fn claim(shared: &Shared, conversation: ConversationId, project: &str) -> anyhow::Result<bool> {
    let _creating = guard(&shared.creating);
    if let Some(owner) = shared.grants.load()?.conversations.get(&conversation) {
        return Ok(owner == project);
    }
    let probe = shared
        .local
        .send(&request::replay(conversation, Sequence::START))?;
    let unused = matches!(probe, Response::Replay(Replay::Events(events)) if events.is_empty());
    if unused {
        // Recorded first, so that a retry after a lost response is accepted.
        shared.grants.assign(conversation, project)?;
    }
    Ok(unused)
}
