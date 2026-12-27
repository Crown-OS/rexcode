//! Runs the adapter against shell scripts that stand in for an ACP agent. No
//! real agent is contacted.

use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use super::AcpProvider;
use crate::{AgentError, AgentEvent, PromptRequest, Provider, RunControl};

/// Answers `initialize` and `session/new`, then reads the prompt into `$prompt`.
const HANDSHAKE: &str = r#"
    read -r initialize
    echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
    read -r created
    echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
    read -r prompt
"#;

/// Sends one reply chunk.
const CHUNK: &str = r#"
    echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}}'
"#;

const END_TURN: &str = r#"
    echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
"#;

/// Starts a descendant that would leave a `survived` file if not killed, then
/// marks itself `ready`.
const DESCENDANT: &str = "(sleep 2; : > survived) & : > ready\n";

fn fake(script: &str) -> AcpProvider {
    AcpProvider::with_command("/bin/sh", vec!["-c".into(), script.into()])
}

fn limited(milliseconds: u64) -> RunControl {
    RunControl {
        timeout: Duration::from_millis(milliseconds),
        ..RunControl::default()
    }
}

fn run_fake(script: &str) -> (Vec<AgentEvent>, Result<(), AgentError>) {
    let mut events = Vec::new();
    let outcome = fake(script).run(
        &PromptRequest::new("hello"),
        &limited(20_000),
        &mut |event| {
            events.push(event);
            Ok(())
        },
    );
    (events, outcome)
}

/// A temporary working directory, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("rexcode-acp-{}-{name}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    fn request(&self) -> PromptRequest {
        PromptRequest {
            working_dir: Some(self.0.clone()),
            ..PromptRequest::new("hello")
        }
    }

    fn assert_descendant_was_killed(&self) {
        assert!(self.0.join("ready").exists(), "descendant never started");
        thread::sleep(Duration::from_secs(3));
        assert!(!self.0.join("survived").exists(), "descendant survived");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Leftover temporary files do not affect the test result.
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_turn_streams_text_and_grants_no_capabilities() {
    let script = r#"
        read -r initialize
        case "$initialize" in *'"method":"initialize"'*) ;; *) exit 11 ;; esac
        case "$initialize" in *'"readTextFile":false'*) ;; *) exit 12 ;; esac
        case "$initialize" in *'"writeTextFile":false'*) ;; *) exit 13 ;; esac
        case "$initialize" in *'"terminal":false'*) ;; *) exit 14 ;; esac
        echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
        read -r created
        case "$created" in *'"mcpServers":[]'*) ;; *) exit 15 ;; esac
        echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
        read -r prompt
        case "$prompt" in *'"text":"hello"'*) ;; *) exit 16 ;; esac
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"thinking"}}}}'
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"other","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"not ours"}}}}'
    "#;
    let (events, outcome) = run_fake(&format!("{script}{CHUNK}{CHUNK}{END_TURN}"));
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(
        events,
        [
            AgentEvent::Started {
                session_id: Some("s1".to_owned()),
                model: None,
            },
            AgentEvent::TextDelta("hi".to_owned()),
            AgentEvent::TextDelta("hi".to_owned()),
        ]
    );
}

#[test]
fn permission_requests_are_rejected() {
    let script = r#"
        echo '{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"s1","options":[{"optionId":"yes","kind":"allow_once"},{"optionId":"always","kind":"allow_always"},{"optionId":"no","kind":"reject_once"}]}}'
        read -r reply
        case "$reply" in *'"id":"p1"'*) ;; *) exit 11 ;; esac
        case "$reply" in *'"optionId":"no"'*) ;; *) exit 12 ;; esac
        case "$reply" in *'"outcome":"selected"'*) ;; *) exit 13 ;; esac
        echo '{"jsonrpc":"2.0","id":9,"method":"session/request_permission","params":{"sessionId":"s1","options":[{"optionId":"yes","kind":"allow_once"}]}}'
        read -r reply
        case "$reply" in *'"outcome":"cancelled"'*) ;; *) exit 14 ;; esac
        case "$reply" in *yes*) exit 15 ;; esac
    "#;
    let (_, outcome) = run_fake(&format!("{HANDSHAKE}{script}{END_TURN}"));
    assert!(outcome.is_ok(), "{outcome:?}");
}

#[test]
fn filesystem_and_terminal_requests_are_refused() {
    let script = r#"
        for method in fs/read_text_file fs/write_text_file terminal/create; do
            echo "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"$method\",\"params\":{}}"
            read -r reply
            case "$reply" in *'"code":-32601'*) ;; *) exit 11 ;; esac
        done
    "#;
    let (_, outcome) = run_fake(&format!("{HANDSHAKE}{script}{END_TURN}"));
    assert!(outcome.is_ok(), "{outcome:?}");
}

#[test]
fn cancellation_notifies_the_agent_and_kills_descendants() -> anyhow::Result<()> {
    let scratch = Scratch::new("cancel")?;
    let wait = r#"
        read -r stop
        case "$stop" in *'"method":"session/cancel"'*) : > cancelled ;; esac
        echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}'
        wait
    "#;
    let script = format!("{DESCENDANT}{HANDSHAKE}{CHUNK}{wait}");
    let control = limited(20_000);
    let cancel = control.cancel.clone();
    let outcome = fake(&script).run(&scratch.request(), &control, &mut |event| {
        if matches!(event, AgentEvent::TextDelta(_)) {
            cancel.cancel();
        }
        Ok(())
    });
    assert!(matches!(outcome, Err(AgentError::Cancelled)), "{outcome:?}");
    assert!(scratch.0.join("cancelled").exists(), "no session/cancel");
    scratch.assert_descendant_was_killed();
    Ok(())
}

#[test]
fn a_silent_agent_times_out_and_its_group_is_killed() -> anyhow::Result<()> {
    let scratch = Scratch::new("timeout")?;
    let script = format!("{DESCENDANT}exec sleep 30");
    let started = Instant::now();
    let outcome = fake(&script).run(&scratch.request(), &limited(500), &mut |_| Ok(()));
    assert!(matches!(outcome, Err(AgentError::TimedOut)), "{outcome:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
    scratch.assert_descendant_was_killed();
    Ok(())
}

#[test]
fn success_cleans_up_descendants() -> anyhow::Result<()> {
    let scratch = Scratch::new("success")?;
    let script = format!("{DESCENDANT}{HANDSHAKE}{END_TURN}");
    let outcome = fake(&script).run(&scratch.request(), &limited(20_000), &mut |_| Ok(()));
    assert!(outcome.is_ok(), "{outcome:?}");
    scratch.assert_descendant_was_killed();
    Ok(())
}

#[test]
fn receiver_error_stops_the_run() {
    let script = format!("{HANDSHAKE}{CHUNK}exec sleep 30");
    let outcome = fake(&script).run(
        &PromptRequest::new("hello"),
        &limited(20_000),
        &mut |event| match event {
            AgentEvent::TextDelta(_) => Err(anyhow::anyhow!("stop")),
            _ => Ok(()),
        },
    );
    assert!(matches!(outcome, Err(AgentError::Sink(_))), "{outcome:?}");
}

#[test]
fn exit_without_a_response_reports_stderr() {
    let (_, outcome) = run_fake("read -r line; echo 'login required' >&2; exit 3");
    assert!(
        matches!(&outcome, Err(AgentError::Failed(message)) if message.contains("login required")),
        "{outcome:?}"
    );
}

#[test]
fn an_error_response_or_early_stop_is_a_failure() {
    let error = r#"
        read -r initialize
        echo '{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"auth required"}}'
    "#;
    let (_, outcome) = run_fake(error);
    assert!(
        matches!(&outcome, Err(AgentError::Failed(message)) if message == "auth required"),
        "{outcome:?}"
    );

    let refusal = r#"echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"refusal"}}'"#;
    let (_, outcome) = run_fake(&format!("{HANDSHAKE}{refusal}"));
    assert!(
        matches!(&outcome, Err(AgentError::Failed(message)) if message.contains("refusal")),
        "{outcome:?}"
    );
}

#[test]
fn unacceptable_output_is_a_protocol_error() {
    for script in [
        "read -r line; echo 'not json'",
        r#"read -r line; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":2}}'"#,
        r#"read -r line; echo '{"jsonrpc":"2.0","id":5,"result":{}}'"#,
    ] {
        let (_, outcome) = run_fake(script);
        assert!(
            matches!(outcome, Err(AgentError::Protocol(_))),
            "{script}: {outcome:?}"
        );
    }
}

#[test]
fn the_program_must_be_configured_as_an_absolute_path() {
    for program in [None, Some(""), Some("agent"), Some("/nonexistent/agent")] {
        let provider = AcpProvider::configured(program.map(Into::into));
        let outcome = provider.run(
            &PromptRequest::new("hello"),
            &RunControl::default(),
            &mut |_| Ok(()),
        );
        assert!(
            matches!(outcome, Err(AgentError::Spawn(_))),
            "{program:?}: {outcome:?}"
        );
    }
}

#[test]
fn unrelated_error_does_not_resolve_the_prompt() {
    let (_, outcome) = run_fake(&format!(
        r#"{HANDSHAKE}
        echo '{{"jsonrpc":"2.0","id":2,"error":{{"code":-32000,"message":"stale"}}}}'
    "#
    ));
    assert!(matches!(outcome, Err(AgentError::Protocol(_))));
}
