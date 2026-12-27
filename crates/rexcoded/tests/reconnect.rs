use anyhow::{Result, bail};
use rexcode_cli::{Client, request::*};
use rexcode_protocol::{ConversationState, Outcome, Response, Submission};
use std::{
    path::Path,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(root: &Path) -> Result<Daemon> {
    let mut daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_rexcoded"))
            .env("XDG_RUNTIME_DIR", root.join("run"))
            .env("XDG_STATE_HOME", root.join("state"))
            .args(["--provider", "mock"])
            .spawn()?,
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(status) = daemon.0.try_wait()? {
            bail!("daemon exited {status}")
        }
        if std::os::unix::net::UnixStream::connect(root.join("run/rexcode/daemon.sock")).is_ok() {
            return Ok(daemon);
        }
        thread::sleep(Duration::from_millis(10));
    }
    bail!("daemon did not start")
}

#[test]
fn resume_after_restart_and_retry_without_second_turn() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let daemon = start(directory.path())?;
    let client = Client::new(directory.path().join("run/rexcode/daemon.sock"))
        .with_response_timeout(Duration::from_secs(3));
    let create = new_command_id()?;
    let conversation = created_conversation(create)?;
    let mut state = ConversationState::new(conversation);
    assert!(matches!(
        client.send(&create_conversation(create, "test".into())?)?,
        Response::Submitted(Submission::Accepted(_))
    ));
    let Response::Replay(history) = client.send(&replay(conversation, state.through()))? else {
        bail!("missing creation events")
    };
    state.resume(&history)?;
    let mut reconnect = state.clone();
    let id = new_command_id()?;
    let request = send_message(id, conversation, "Hello 世界".into())?;
    assert!(matches!(
        client.send(&request)?,
        Response::Submitted(Submission::Accepted(_))
    ));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let Response::Replay(history) = client.send(&replay(conversation, state.through()))? else {
            bail!("missing events")
        };
        state.resume(&history)?;
        if let Some(outcome) = state.command(id).and_then(|r| r.outcome.as_ref()) {
            assert_eq!(outcome, &Outcome::Succeeded);
            break;
        }
        if Instant::now() > deadline {
            bail!("turn did not finish")
        }
        thread::sleep(Duration::from_millis(10));
    }
    drop(daemon);
    let _restart = start(directory.path())?;
    assert!(matches!(
        client.send(&request)?,
        Response::Submitted(Submission::Duplicate(_))
    ));
    let Response::Replay(history) = client.send(&replay(conversation, reconnect.through()))? else {
        bail!("missing replay")
    };
    reconnect.resume(&history)?;
    assert_eq!(reconnect, state);
    assert_eq!(state.messages().len(), 2);
    assert_eq!(state.messages()[1].text, "Mock reply: Hello 世界");
    Ok(())
}
