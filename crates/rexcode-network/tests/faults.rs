//! Network faults, revocation, reconnection and lost acknowledgements, over
//! real loopback mutual TLS against a real daemon with the mock provider.
//!
//! Clients reach the host through a TCP relay that damages one exchange on
//! demand. Each test has its own daemon, host, relay, ports and directories.

use std::fs::Permissions;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use rexcode_cli::{Client, paths, request};
use rexcode_network::{
    GrantStore, Host, HostConfig, Identity, RemoteClient, RemoteSession, load_certificate,
};
use rexcode_protocol::{ConversationId, Event, Replay, Request, Response, Sequence, Submission};
use rexcoded::Provider;

const TIMEOUT: Duration = Duration::from_secs(5);

/// Damage applied once, to the next bytes travelling in the affected direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    /// The connection drops before the request reaches the host.
    LoseRequest,
    /// The connection drops partway through the request.
    TruncateRequest,
    /// The request is altered in transit.
    CorruptRequest,
    /// The host answers, but the connection drops before the client hears it.
    LoseReply,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    ToHost,
    ToClient,
}

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Link {
    upstream: Mutex<SocketAddr>,
    fault: Mutex<Option<Fault>>,
}

/// A loopback relay. Its threads run until the test process exits.
struct Relay {
    address: SocketAddr,
    link: Arc<Link>,
}

impl Relay {
    fn start(upstream: SocketAddr) -> anyhow::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let link = Arc::new(Link {
            upstream: Mutex::new(upstream),
            fault: Mutex::new(None),
        });
        let shared = Arc::clone(&link);
        thread::spawn(move || {
            for client in listener.incoming() {
                if let Err(error) = client
                    .map_err(anyhow::Error::from)
                    .and_then(|client| join(&shared, client))
                {
                    eprintln!("test relay: {error:#}");
                }
            }
        });
        Ok(Self { address, link })
    }

    fn inject(&self, fault: Fault) {
        *guard(&self.link.fault) = Some(fault);
    }

    /// Fails if the injected fault never happened, so no test passes vacuously.
    fn fired(&self) -> anyhow::Result<()> {
        let pending = *guard(&self.link.fault);
        ensure!(pending.is_none(), "fault not applied: {pending:?}");
        Ok(())
    }
}

fn join(link: &Arc<Link>, client: TcpStream) -> anyhow::Result<()> {
    let upstream = *guard(&link.upstream);
    let host = TcpStream::connect_timeout(&upstream, TIMEOUT)?;
    for (from, to, direction) in [
        (client.try_clone()?, host.try_clone()?, Direction::ToHost),
        (host, client, Direction::ToClient),
    ] {
        let link = Arc::clone(link);
        thread::spawn(move || pump(&link, from, to, direction));
    }
    Ok(())
}

fn pump(link: &Link, mut from: TcpStream, mut to: TcpStream, direction: Direction) {
    let mut buffer = [0; 8192];
    loop {
        let count = match from.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => count,
        };
        let fault = guard(&link.fault)
            .take_if(|fault| (*fault == Fault::LoseReply) == (direction == Direction::ToClient));
        match fault {
            None => {}
            Some(Fault::LoseRequest | Fault::LoseReply) => break,
            Some(Fault::TruncateRequest) => {
                let _ = to.write_all(&buffer[..count / 2]);
                break;
            }
            // The last byte belongs to the record's authentication tag.
            Some(Fault::CorruptRequest) => buffer[count - 1] ^= 1,
        }
        if to.write_all(&buffer[..count]).is_err() {
            break;
        }
    }
    let _ = from.shutdown(Shutdown::Both);
    let _ = to.shutdown(Shutdown::Both);
}

struct Keys {
    certificate: PathBuf,
    key: PathBuf,
}

struct Fixture {
    root: tempfile::TempDir,
    local: Client,
    grants: GrantStore,
    server: Keys,
    host: Option<Host>,
    relay: Relay,
}

impl Fixture {
    /// The daemon thread runs until the test process exits.
    fn start() -> anyhow::Result<Self> {
        let root = tempfile::tempdir()?;
        let runtime = root.path().join("run");
        let state = root.path().join("state");
        let local = Client::new(paths::socket_path(&runtime)).with_response_timeout(TIMEOUT);
        thread::spawn(move || {
            if let Err(error) = rexcoded::run(Provider::Mock, &runtime, &state) {
                eprintln!("test daemon stopped: {error:#}");
            }
        });
        let probe = request::replay(new_conversation()?, Sequence::START);
        let started = Instant::now();
        while local.send(&probe).is_err() {
            ensure!(started.elapsed() < TIMEOUT, "the daemon did not start");
            thread::sleep(Duration::from_millis(20));
        }
        let server = keys(&root, "server")?;
        let grants = GrantStore::new(root.path().join("grants.json"));
        let host = start_host(&server, &grants, local.clone())?;
        let relay = Relay::start(host.address())?;
        Ok(Self {
            root,
            local,
            grants,
            server,
            host: Some(host),
            relay,
        })
    }

    /// Stops the host, closing its connections, and starts another in its
    /// place. Clients keep using the relay's address.
    fn restart_host(&mut self, local: Client) -> anyhow::Result<()> {
        drop(self.host.take());
        let host = start_host(&self.server, &self.grants, local)?;
        *guard(&self.relay.link.upstream) = host.address();
        self.host = Some(host);
        Ok(())
    }

    fn peer(&self, name: &str, project: &str) -> anyhow::Result<Keys> {
        let keys = keys(&self.root, name)?;
        self.grants.grant(name, &keys.certificate, project)?;
        Ok(keys)
    }

    fn client(&self, keys: &Keys) -> anyhow::Result<RemoteClient> {
        RemoteClient::new(
            self.relay.address,
            None,
            &Identity::load(&keys.certificate, &keys.key)?,
            load_certificate(&self.server.certificate)?,
        )
    }

    /// Creates a conversation in the session's project.
    fn conversation(&self, session: &mut RemoteSession) -> anyhow::Result<ConversationId> {
        let (creation, conversation) = create()?;
        accepted(session.send(&creation)?)?;
        Ok(conversation)
    }

    /// How often `text` was appended, according to the daemon itself.
    fn appended(&self, conversation: ConversationId, text: &str) -> anyhow::Result<usize> {
        let replay = request::replay(conversation, Sequence::START);
        Ok(events(self.local.send(&replay)?)?
            .iter()
            .filter(|event| {
                matches!(event, Event::MessageAppended { text: appended, .. } if appended == text)
            })
            .count())
    }

    fn created(&self, conversation: ConversationId) -> anyhow::Result<usize> {
        let replay = request::replay(conversation, Sequence::START);
        Ok(events(self.local.send(&replay)?)?
            .iter()
            .filter(|event| matches!(event, Event::ConversationCreated { .. }))
            .count())
    }
}

fn start_host(server: &Keys, grants: &GrantStore, local: Client) -> anyhow::Result<Host> {
    Host::start(HostConfig {
        listen: "127.0.0.1:0".parse()?,
        identity: Identity::load(&server.certificate, &server.key)?,
        grants: grants.clone(),
        local,
    })
}

fn keys(root: &tempfile::TempDir, name: &str) -> anyhow::Result<Keys> {
    let generated = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()])?;
    let certificate = root.path().join(format!("{name}.pem"));
    let key = root.path().join(format!("{name}.key"));
    std::fs::write(&certificate, generated.cert.pem())?;
    std::fs::write(&key, generated.signing_key.serialize_pem())?;
    std::fs::set_permissions(&key, Permissions::from_mode(0o600))?;
    Ok(Keys { certificate, key })
}

fn new_conversation() -> anyhow::Result<ConversationId> {
    request::created_conversation(request::new_command_id()?)
}

fn create() -> anyhow::Result<(Request, ConversationId)> {
    let command = request::new_command_id()?;
    Ok((
        request::create_conversation(command, "title".into())?,
        request::created_conversation(command)?,
    ))
}

fn message(conversation: ConversationId, text: &str) -> anyhow::Result<Request> {
    request::send_message(request::new_command_id()?, conversation, text.into())
}

fn accepted(response: Response) -> anyhow::Result<()> {
    ensure!(
        matches!(response, Response::Submitted(Submission::Accepted(_))),
        "not accepted: {response:?}"
    );
    Ok(())
}

fn duplicate(response: Response) -> anyhow::Result<()> {
    ensure!(
        matches!(response, Response::Submitted(Submission::Duplicate(_))),
        "not recognized as a retry: {response:?}"
    );
    Ok(())
}

fn events(response: Response) -> anyhow::Result<Vec<Event>> {
    let Response::Replay(Replay::Events(events)) = response else {
        bail!("expected events: {response:?}");
    };
    Ok(events.into_iter().map(|envelope| envelope.event).collect())
}

#[test]
fn a_request_damaged_in_transit_is_not_applied_and_can_be_retried() -> anyhow::Result<()> {
    let fixture = Fixture::start()?;
    let client = fixture.client(&fixture.peer("laptop", "alpha")?)?;

    for fault in [
        Fault::LoseRequest,
        Fault::TruncateRequest,
        Fault::CorruptRequest,
    ] {
        let mut session = client.connect("alpha")?;
        // One conversation per fault, so no earlier turn can be in the way.
        let conversation = fixture.conversation(&mut session)?;
        let send = message(conversation, "intact")?;

        fixture.relay.inject(fault);
        assert!(session.send(&send).is_err(), "{fault:?} went unnoticed");
        fixture.relay.fired()?;
        assert!(session.send(&send).is_err(), "a failed session was reused");
        assert_eq!(fixture.appended(conversation, "intact")?, 0, "{fault:?}");

        accepted(client.connect("alpha")?.send(&send)?)?;
        assert_eq!(fixture.appended(conversation, "intact")?, 1, "{fault:?}");
    }
    Ok(())
}

#[test]
fn a_message_whose_acknowledgement_is_lost_is_applied_once() -> anyhow::Result<()> {
    let fixture = Fixture::start()?;
    let client = fixture.client(&fixture.peer("laptop", "alpha")?)?;
    let mut session = client.connect("alpha")?;
    let conversation = fixture.conversation(&mut session)?;
    let send = message(conversation, "only once")?;

    fixture.relay.inject(Fault::LoseReply);
    assert!(session.send(&send).is_err());
    assert!(
        session
            .send(&send)
            .is_err_and(|e| e.to_string().contains("reconnect"))
    );
    fixture.relay.fired()?;
    assert_eq!(fixture.appended(conversation, "only once")?, 1);

    // Losing the retry's answer too changes nothing.
    let mut second = client.connect("alpha")?;
    fixture.relay.inject(Fault::LoseReply);
    assert!(second.send(&send).is_err());
    fixture.relay.fired()?;

    let mut third = client.connect("alpha")?;
    duplicate(third.send(&send)?)?;
    assert_eq!(fixture.appended(conversation, "only once")?, 1);
    Ok(())
}

#[test]
fn a_creation_whose_acknowledgement_is_lost_stays_with_its_project() -> anyhow::Result<()> {
    let fixture = Fixture::start()?;
    let client = fixture.client(&fixture.peer("laptop", "alpha")?)?;
    let other = fixture.client(&fixture.peer("desktop", "beta")?)?;
    let (creation, conversation) = create()?;

    let mut session = client.connect("alpha")?;
    fixture.relay.inject(Fault::LoseReply);
    assert!(session.send(&creation).is_err());
    fixture.relay.fired()?;

    // Another project cannot take over the unacknowledged conversation.
    let response = other.connect("beta")?.send(&creation)?;
    ensure!(
        matches!(&response, Response::Error(text) if text.contains("not available")),
        "not refused: {response:?}"
    );

    duplicate(client.connect("alpha")?.send(&creation)?)?;
    assert_eq!(fixture.created(conversation)?, 1);
    Ok(())
}

#[test]
fn a_restarted_host_accepts_reconnection_and_retries() -> anyhow::Result<()> {
    let mut fixture = Fixture::start()?;
    let client = fixture.client(&fixture.peer("laptop", "alpha")?)?;
    let mut session = client.connect("alpha")?;
    let conversation = fixture.conversation(&mut session)?;
    let send = message(conversation, "before restart")?;
    accepted(session.send(&send)?)?;

    fixture.restart_host(fixture.local.clone())?;
    session
        .wait_closed(TIMEOUT)
        .context("stopping the host did not close the session")?;
    assert!(session.send(&send).is_err());

    let mut session = client.connect("alpha")?;
    duplicate(session.send(&send)?)?;
    events(session.send(&request::replay(conversation, Sequence::START))?)?;
    assert_eq!(fixture.appended(conversation, "before restart")?, 1);
    Ok(())
}

#[test]
fn an_unreachable_daemon_claims_nothing_and_a_retry_succeeds() -> anyhow::Result<()> {
    let mut fixture = Fixture::start()?;
    let client = fixture.client(&fixture.peer("laptop", "alpha")?)?;
    let (creation, conversation) = create()?;
    let missing = Client::new(fixture.root.path().join("missing.sock"));
    fixture.restart_host(missing)?;

    let mut session = client.connect("alpha")?;
    // The second answer shows that the failure left the session usable.
    for _ in 0..2 {
        let response = session.send(&creation)?;
        ensure!(
            matches!(&response, Response::Error(text) if text.contains("could not complete")),
            "unexpected: {response:?}"
        );
    }
    assert!(fixture.grants.load()?.conversations.is_empty());

    fixture.restart_host(fixture.local.clone())?;
    accepted(client.connect("alpha")?.send(&creation)?)?;
    assert_eq!(fixture.created(conversation)?, 1);
    Ok(())
}

#[test]
fn a_request_sent_after_revocation_is_not_applied() -> anyhow::Result<()> {
    let fixture = Fixture::start()?;
    let laptop = fixture.peer("laptop", "alpha")?;
    let client = fixture.client(&laptop)?;
    let mut session = client.connect("alpha")?;
    let conversation = fixture.conversation(&mut session)?;
    let send = message(conversation, "too late")?;

    // No waiting: the request may arrive before the host's periodic check.
    fixture.grants.revoke("laptop", "alpha")?;
    assert!(session.send(&send).is_err());
    assert!(client.connect("alpha").is_err());
    assert_eq!(fixture.appended(conversation, "too late")?, 0);

    // Granting again admits new connections, not the closed session.
    fixture
        .grants
        .grant("laptop", &laptop.certificate, "alpha")?;
    assert!(session.send(&send).is_err());
    accepted(client.connect("alpha")?.send(&send)?)?;
    assert_eq!(fixture.appended(conversation, "too late")?, 1);
    Ok(())
}

#[test]
fn revocation_after_a_lost_acknowledgement_blocks_the_retry() -> anyhow::Result<()> {
    let fixture = Fixture::start()?;
    let laptop = fixture.peer("laptop", "alpha")?;
    // Keeps the certificate provisioned, so only the project grant is missing.
    fixture
        .grants
        .grant("laptop", &laptop.certificate, "beta")?;
    let client = fixture.client(&laptop)?;
    let mut session = client.connect("alpha")?;
    let conversation = fixture.conversation(&mut session)?;
    let send = message(conversation, "kept")?;

    fixture.relay.inject(Fault::LoseReply);
    assert!(session.send(&send).is_err());
    fixture.relay.fired()?;
    fixture.grants.revoke("laptop", "alpha")?;

    assert!(client.connect("alpha").is_err());
    let response = client.connect("beta")?.send(&send)?;
    ensure!(
        matches!(&response, Response::Error(text) if text.contains("not available")),
        "not refused: {response:?}"
    );
    // Revocation does not undo what the daemon already accepted.
    assert_eq!(fixture.appended(conversation, "kept")?, 1);

    fixture
        .grants
        .grant("laptop", &laptop.certificate, "alpha")?;
    duplicate(client.connect("alpha")?.send(&send)?)?;
    assert_eq!(fixture.appended(conversation, "kept")?, 1);
    Ok(())
}
