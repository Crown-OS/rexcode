//! Loopback mutual TLS against a real daemon with the mock provider.

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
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

struct Keys {
    certificate: PathBuf,
    key: PathBuf,
}

impl Keys {
    fn identity(&self) -> anyhow::Result<Identity> {
        Identity::load(&self.certificate, &self.key)
    }
}

struct Fixture {
    root: tempfile::TempDir,
    local: Client,
    grants: GrantStore,
    server: Keys,
    host: Host,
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
        let host = Host::start(HostConfig {
            listen: "127.0.0.1:0".parse()?,
            identity: server.identity()?,
            grants: grants.clone(),
            local: local.clone(),
        })?;
        Ok(Self {
            root,
            local,
            grants,
            server,
            host,
        })
    }

    fn peer(&self, name: &str, project: &str) -> anyhow::Result<Keys> {
        let keys = keys(&self.root, name)?;
        self.grants.grant(name, &keys.certificate, project)?;
        Ok(keys)
    }

    fn connect(&self, keys: &Keys, project: &str) -> anyhow::Result<RemoteSession> {
        RemoteClient::new(
            self.host.address(),
            None,
            &keys.identity()?,
            load_certificate(&self.server.certificate)?,
        )?
        .connect(project)
    }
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

fn refused(response: Response) -> anyhow::Result<()> {
    ensure!(
        matches!(&response, Response::Error(text) if text.contains("not available")),
        "not refused: {response:?}"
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
fn granted_peer_creates_sends_and_replays() -> anyhow::Result<()> {
    let fixture = Fixture::start()?;
    let laptop = fixture.peer("laptop", "alpha")?;
    let mut session = fixture.connect(&laptop, "alpha")?;
    let (creation, conversation) = create()?;
    accepted(session.send(&creation)?)?;
    let retried = session.send(&creation)?;
    ensure!(matches!(
        retried,
        Response::Submitted(Submission::Duplicate(_))
    ));
    accepted(session.send(&message(conversation, "from afar")?)?)?;
    let replayed = events(session.send(&request::replay(conversation, Sequence::START))?)?;
    ensure!(
        replayed.iter().any(
            |event| matches!(event, Event::MessageAppended { text, .. } if text == "from afar")
        )
    );
    Ok(())
}

#[test]
fn rejects_wrong_identities() -> anyhow::Result<()> {
    let fixture = Fixture::start()?;
    let laptop = fixture.peer("laptop", "alpha")?;
    let stranger = keys(&fixture.root, "stranger")?;
    assert!(fixture.connect(&stranger, "alpha").is_err());

    // A client expecting a different host certificate refuses this one.
    let client = RemoteClient::new(
        fixture.host.address(),
        None,
        &laptop.identity()?,
        load_certificate(&stranger.certificate)?,
    )?;
    assert!(client.connect("alpha").is_err());

    // The genuine pair still works.
    fixture.connect(&laptop, "alpha")?;
    Ok(())
}

#[test]
fn a_project_grant_reaches_no_other_conversation() -> anyhow::Result<()> {
    let fixture = Fixture::start()?;
    let laptop = fixture.peer("laptop", "alpha")?;
    let desktop = fixture.peer("desktop", "beta")?;
    assert!(fixture.connect(&laptop, "beta").is_err());

    let (creation, beta) = create()?;
    accepted(fixture.connect(&desktop, "beta")?.send(&creation)?)?;
    let (local_creation, private) = create()?;
    accepted(fixture.local.send(&local_creation)?)?;

    let mut session = fixture.connect(&laptop, "alpha")?;
    for conversation in [beta, private] {
        refused(session.send(&request::replay(conversation, Sequence::START))?)?;
        refused(session.send(&message(conversation, "intrude")?)?)?;
    }
    // Naming an existing conversation in a creation does not claim it.
    refused(session.send(&local_creation)?)?;
    refused(session.send(&creation)?)?;
    refused(session.send(&request::replay(private, Sequence::START))?)?;

    // Only an explicit assignment on the host exposes a local conversation.
    fixture.grants.assign(private, "alpha")?;
    events(session.send(&request::replay(private, Sequence::START))?)?;
    Ok(())
}

#[test]
fn revocation_closes_active_sessions_and_blocks_new_ones() -> anyhow::Result<()> {
    let fixture = Fixture::start()?;
    let laptop = fixture.peer("laptop", "alpha")?;
    fixture
        .grants
        .grant("laptop", &laptop.certificate, "beta")?;
    let desktop = fixture.peer("desktop", "alpha")?;
    let mut revoked = fixture.connect(&laptop, "alpha")?;
    let mut other_project = fixture.connect(&laptop, "beta")?;
    let mut other_peer = fixture.connect(&desktop, "alpha")?;
    assert!(revoked.wait_closed(Duration::from_millis(500)).is_err());

    // The timed-out read above leaves TLS state intact.
    fixture.grants.revoke("laptop", "alpha")?;
    revoked
        .wait_closed(TIMEOUT)
        .context("revocation did not close the session")?;
    assert!(fixture.connect(&laptop, "alpha").is_err());
    let probe = request::replay(new_conversation()?, Sequence::START);
    refused(other_project.send(&probe)?)?;
    refused(other_peer.send(&probe)?)?;

    // Removing the last grant forgets the certificate.
    fixture.grants.revoke("laptop", "beta")?;
    other_project.wait_closed(TIMEOUT)?;
    assert!(fixture.connect(&laptop, "beta").is_err());
    ensure!(!fixture.grants.load()?.peers.contains_key("laptop"));
    Ok(())
}

#[test]
fn a_damaged_grants_file_closes_sessions() -> anyhow::Result<()> {
    let fixture = Fixture::start()?;
    let laptop = fixture.peer("laptop", "alpha")?;
    let mut session = fixture.connect(&laptop, "alpha")?;
    std::fs::write(fixture.root.path().join("grants.json"), "{")?;
    session.wait_closed(TIMEOUT)
}

#[test]
fn refuses_public_addresses_and_shared_keys() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = keys(&root, "server")?;
    for listen in ["0.0.0.0:0", "8.8.8.8:0"] {
        let config = HostConfig {
            listen: listen.parse()?,
            identity: server.identity()?,
            grants: GrantStore::new(root.path().join("grants.json")),
            local: Client::new(root.path().join("daemon.sock")),
        };
        assert!(Host::start(config).is_err(), "listened on {listen}");
    }
    std::fs::set_permissions(&server.key, Permissions::from_mode(0o644))?;
    assert!(server.identity().is_err());
    Ok(())
}

#[test]
fn one_certificate_names_one_peer() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let grants = GrantStore::new(root.path().join("grants.json"));
    let first = keys(&root, "first")?;
    let second = keys(&root, "second")?;
    grants.grant("laptop", &first.certificate, "alpha")?;
    assert!(grants.grant("other", &first.certificate, "alpha").is_err());
    assert!(
        grants
            .grant("laptop", &second.certificate, "alpha")
            .is_err()
    );
    assert!(
        grants
            .grant("bad name", &second.certificate, "alpha")
            .is_err()
    );
    Ok(())
}
