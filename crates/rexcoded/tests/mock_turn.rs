//! A mock turn replayed over new connections, through the real engine.

use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure};
use rexcode_cli::{Client, paths, request};
use rexcode_protocol::{
    CommandId, Event, EventEnvelope, Outcome, Replay, Request, Response, Sequence, Submission,
};
use rexcoded::{Instance, Provider};

fn submit(client: &Client, request: &Request) -> anyhow::Result<Submission> {
    match client.send(request)? {
        Response::Submitted(submission) => Ok(submission),
        Response::Error(message) => bail!("submit failed: {message}"),
        Response::Replay(_) => bail!("unexpected replay"),
    }
}

fn replay(client: &Client, request: &Request) -> anyhow::Result<Vec<EventEnvelope>> {
    match client.send(request)? {
        Response::Replay(Replay::Events(events)) => Ok(events),
        Response::Error(message) => bail!("replay failed: {message}"),
        _ => bail!("expected events"),
    }
}

fn accepted(events: &[EventEnvelope], command: CommandId) -> usize {
    events
        .iter()
        .filter(|envelope| {
            matches!(
                &envelope.event,
                Event::CommandAccepted { command_id, .. } if *command_id == command
            )
        })
        .count()
}

#[test]
fn replays_a_mock_turn_after_reconnect() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let runtime = root.path().join("run");
    let state = root.path().join("state");
    let daemon_runtime = runtime.clone();
    thread::spawn(move || {
        if let Err(error) = rexcoded::run(Provider::Mock, &daemon_runtime, &state) {
            eprintln!("daemon failed: {error:#}");
        }
    });
    let socket = paths::socket_path(&runtime);
    for _ in 0..500 {
        if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    ensure!(socket.exists(), "daemon did not start");
    assert!(Instance::acquire(&runtime, &root.path().join("other")).is_err());

    let client = Client::new(socket).with_response_timeout(Duration::from_secs(10));
    let create_id = request::new_command_id()?;
    let conversation = request::created_conversation(create_id)?;
    submit(
        &client,
        &request::create_conversation(create_id, "Mock".into())?,
    )?;
    let send_id = request::new_command_id()?;
    let send = request::send_message(send_id, conversation, "héllo".into())?;
    assert!(matches!(submit(&client, &send)?, Submission::Accepted(_)));

    let events = replay(&client, &request::replay(conversation, Sequence::START))?;
    assert_eq!(accepted(&events, send_id), 1);

    assert!(matches!(submit(&client, &send)?, Submission::Duplicate(_)));
    // Acceptance precedes the asynchronous reply. Compare the two replay
    // windows only once the final outcome has been journaled.
    let deadline = Instant::now() + Duration::from_secs(10);
    let again = loop {
        let events = replay(&client, &request::replay(conversation, Sequence::START))?;
        if events.iter().any(|e| {
            matches!(&e.event,
            Event::OutcomeRecorded { command_id, outcome: Outcome::Succeeded }
                if *command_id == send_id)
        }) {
            break events;
        }
        ensure!(Instant::now() < deadline, "mock turn did not succeed");
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(accepted(&again, send_id), 1);

    let Some(first) = again.first() else {
        bail!("no events");
    };
    let rest = replay(&client, &request::replay(conversation, first.sequence))?;
    assert_eq!(rest, again[1..]);
    Ok(())
}
