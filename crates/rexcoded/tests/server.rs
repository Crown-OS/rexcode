//! Socket behaviour, using a stand-in for the engine.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use anyhow::ensure;
use rexcode_cli::{Client, request, wire};
use rexcode_protocol::{Request, Response, Sequence};
use rexcoded::{Limits, serve};

const TIMEOUT: Duration = Duration::from_secs(5);

/// Answers every request with an error naming its kind. The thread runs until
/// the test process exits.
fn start(limits: Limits) -> anyhow::Result<(tempfile::TempDir, PathBuf)> {
    let root = tempfile::tempdir()?;
    let socket = root.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket)?;
    thread::spawn(move || {
        serve(listener, limits, |request| match request {
            Request::Subscribe { .. } => Ok(Response::Error("handled".into())),
            Request::Submit(_) => Err(anyhow::anyhow!("handler failed")),
        })
    });
    Ok((root, socket))
}

fn replay_request() -> anyhow::Result<Request> {
    let conversation = request::created_conversation(request::new_command_id()?)?;
    Ok(request::replay(conversation, Sequence::START))
}

fn expect_error(response: Response, part: &str) -> anyhow::Result<()> {
    let Response::Error(message) = response else {
        anyhow::bail!("expected an error response");
    };
    ensure!(message.contains(part), "unexpected error: {message}");
    Ok(())
}

#[test]
fn answers_successive_connections_and_reports_handler_errors() -> anyhow::Result<()> {
    let (_root, socket) = start(Limits::default())?;
    let client = Client::new(socket).with_response_timeout(TIMEOUT);
    expect_error(client.send(&replay_request()?)?, "handled")?;
    let create = request::create_conversation(request::new_command_id()?, "t".into())?;
    expect_error(client.send(&create)?, "handler failed")?;
    expect_error(client.send(&replay_request()?)?, "handled")
}

#[test]
fn idle_client_does_not_block_others_and_is_timed_out() -> anyhow::Result<()> {
    let (_root, socket) = start(Limits {
        io_timeout: Duration::from_millis(500),
        ..Limits::default()
    })?;
    let mut idle = UnixStream::connect(&socket)?;
    let client = Client::new(&socket).with_response_timeout(TIMEOUT);
    expect_error(client.send(&replay_request()?)?, "handled")?;
    let response = wire::read_message(&mut idle, wire::MAX_RESPONSE_BYTES, TIMEOUT)?;
    expect_error(response, "timed out")
}

#[test]
fn rejects_malformed_and_oversized_requests() -> anyhow::Result<()> {
    let (_root, socket) = start(Limits::default())?;
    for (bytes, part) in [
        (b"{}\n".to_vec(), "invalid message"),
        (vec![b' '; wire::MAX_REQUEST_BYTES + 1], "exceeds"),
    ] {
        let mut stream = UnixStream::connect(&socket)?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.write_all(&bytes)?;
        let response = wire::read_message(&mut stream, wire::MAX_RESPONSE_BYTES, TIMEOUT)?;
        expect_error(response, part)?;
    }
    Ok(())
}

#[test]
fn closes_connections_over_the_limit() -> anyhow::Result<()> {
    let (_root, socket) = start(Limits {
        max_connections: 1,
        ..Limits::default()
    })?;
    let _occupant = UnixStream::connect(&socket)?;
    let mut refused = UnixStream::connect(&socket)?;
    refused.set_read_timeout(Some(TIMEOUT))?;
    assert_eq!(refused.read(&mut [0; 1])?, 0);
    Ok(())
}
