//! Exercises the adapter against shell scripts that stand in for
//! `codex app-server`. No real provider is contacted.

use std::time::{Duration, Instant};

use super::CodexProvider;
use crate::{AgentError, AgentEvent, PromptRequest, Provider, RunControl, Usage};

/// Answers up to and including the `turn/start` request.
const HANDSHAKE: &str = r#"
expect() {
    read -r line || exit 20
    case $line in *"$1"*) ;; *) echo "expected $1" >&2; exit 21 ;; esac
}
[ "$1" = app-server ] || exit 22
expect '"method":"initialize"'
echo '{"id":1,"result":{}}'
expect '"method":"initialized"'
expect '"method":"thread/start"'
case $line in *'"sandbox":"read-only"'*) ;; *) exit 23 ;; esac
case $line in *'"approvalPolicy":"untrusted"'*) ;; *) exit 24 ;; esac
echo '{"id":2,"result":{"thread":{"id":"t"},"model":"m"}}'
expect '"method":"turn/start"'
"#;

const STARTED_TURN: &str = r#"echo '{"id":3,"result":{"turn":{"id":"u","status":"inProgress"}}}'"#;

const COMPLETED: &str = r#"echo '{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"u","status":"completed"}}}'"#;

fn fake(script: &str) -> CodexProvider {
    CodexProvider::with_command(
        "/bin/sh",
        vec!["-c".into(), script.into(), "fake-codex".into()],
    )
}

fn run_script(
    script: &str,
    prompt: &str,
    control: &RunControl,
) -> (Vec<AgentEvent>, Result<(), AgentError>) {
    let mut events = Vec::new();
    let outcome = fake(script).run(&PromptRequest::new(prompt), control, &mut |event| {
        events.push(event);
        Ok(())
    });
    (events, outcome)
}

fn run_turn(body: &str) -> (Vec<AgentEvent>, Result<(), AgentError>) {
    let script = format!("{HANDSHAKE}\n{STARTED_TURN}\n{body}");
    run_script(&script, "hello", &limited(20_000))
}

fn limited(milliseconds: u64) -> RunControl {
    RunControl {
        timeout: Duration::from_millis(milliseconds),
        ..RunControl::default()
    }
}

fn delta(text: &str) -> AgentEvent {
    AgentEvent::TextDelta(text.to_owned())
}

fn started() -> AgentEvent {
    AgentEvent::Started {
        session_id: Some("t".to_owned()),
        model: Some("m".to_owned()),
    }
}

#[test]
fn streams_text_once_and_reports_usage() {
    let body = r#"
        echo '{"method":"turn/started","params":{"threadId":"t","turn":{"id":"u"}}}'
        echo '{"method":"item/agentMessage/delta","params":{"threadId":"t","itemId":"a","delta":"Hel"}}'
        echo '{"method":"item/agentMessage/delta","params":{"threadId":"other","itemId":"x","delta":"no"}}'
        echo '{"method":"item/agentMessage/delta","params":{"threadId":"t","itemId":"a","delta":"lo"}}'
        echo '{"method":"item/completed","params":{"threadId":"t","item":{"type":"agentMessage","id":"a","text":"Hello"}}}'
        echo '{"method":"item/completed","params":{"threadId":"t","item":{"type":"agentMessage","id":"b","text":"!"}}}'
        echo '{"method":"thread/tokenUsage/updated","params":{"threadId":"t","tokenUsage":{"total":{"inputTokens":10,"cachedInputTokens":4,"outputTokens":2}}}}'
    "#;
    let (events, outcome) = run_turn(&format!("{body}\n{COMPLETED}"));
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(
        events,
        vec![
            started(),
            delta("Hel"),
            delta("lo"),
            delta("!"),
            AgentEvent::Usage(Usage {
                input_tokens: Some(6),
                output_tokens: Some(2),
                cache_read_tokens: Some(4),
                cache_write_tokens: None,
                cost_micro_usd: None,
            }),
        ]
    );
}

#[test]
fn every_approval_request_is_declined() {
    for (method, answer) in [
        (
            "item/commandExecution/requestApproval",
            r#""decision":"decline""#,
        ),
        ("item/fileChange/requestApproval", r#""decision":"decline""#),
        ("execCommandApproval", r#""decision":"denied""#),
        ("applyPatchApproval", r#""decision":"denied""#),
        ("item/permissions/requestApproval", r#""permissions":{}"#),
        ("mcpServer/elicitation/request", r#""action":"decline""#),
        ("item/tool/call", r#""code":-32601"#),
    ] {
        // The server's ids are separate from the client's and may collide.
        let body = format!(
            "echo '{{\"id\":1,\"method\":\"{method}\",\"params\":{{\"threadId\":\"t\"}}}}'\n\
             expect '{answer}'\n\
             case $line in *'\"id\":1'*) ;; *) exit 25 ;; esac\n\
             {COMPLETED}"
        );
        let (_, outcome) = run_turn(&body);
        assert!(outcome.is_ok(), "{method}: {outcome:?}");
    }
}

#[test]
fn failed_turn_reports_its_message_and_usage() {
    let body = r#"
        echo '{"method":"error","params":{"threadId":"t","willRetry":true,"error":{"message":"retrying"}}}'
        echo '{"method":"thread/tokenUsage/updated","params":{"threadId":"t","tokenUsage":{"total":{"outputTokens":1}}}}'
        echo '{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"u","status":"failed","error":{"message":"quota exceeded"}}}}'
    "#;
    let (events, outcome) = run_turn(body);
    assert!(
        matches!(&outcome, Err(AgentError::Failed(message)) if message == "quota exceeded"),
        "{outcome:?}"
    );
    assert!(matches!(events.last(), Some(AgentEvent::Usage(_))));
}

#[test]
fn request_error_fails_the_run() {
    let script = r#"
        read -r line
        echo '{"id":1,"error":{"code":-32000,"message":"login required"}}'
    "#;
    let (events, outcome) = run_script(script, "hello", &limited(20_000));
    assert!(
        matches!(&outcome, Err(AgentError::Failed(message)) if message == "login required"),
        "{outcome:?}"
    );
    assert!(events.is_empty());
}

#[test]
fn malformed_output_is_rejected() {
    for line in ["not json", "{}", r#"{"id":1}"#] {
        let script = format!("read -r line; echo '{line}'");
        let (_, outcome) = run_script(&script, "hello", &limited(20_000));
        assert!(
            matches!(outcome, Err(AgentError::Protocol(_))),
            "{line}: {outcome:?}"
        );
    }
}

#[test]
fn exit_without_a_result_reports_stderr() {
    let script = "read -r line; echo 'broken install' >&2; exit 3";
    let (_, outcome) = run_script(script, "hello", &limited(20_000));
    assert!(
        matches!(&outcome, Err(AgentError::Failed(message)) if message.contains("broken install")),
        "{outcome:?}"
    );
}

#[test]
fn large_prompt_and_diagnostics_do_not_deadlock() {
    let script = format!("head -c 200000 /dev/zero >&2\n{HANDSHAKE}\n{STARTED_TURN}\n{COMPLETED}");
    let (_, outcome) = run_script(&script, &"x".repeat(200_000), &limited(20_000));
    assert!(outcome.is_ok(), "{outcome:?}");
}

#[test]
fn silent_server_times_out() {
    let started = Instant::now();
    let (_, outcome) = run_script("exec sleep 30", "hello", &limited(100));
    assert!(matches!(outcome, Err(AgentError::TimedOut)), "{outcome:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn unanswered_interrupt_does_not_delay_a_timeout() {
    let started = Instant::now();
    let (_, outcome) = run_script(
        &format!("{HANDSHAKE}\n{STARTED_TURN}\nexec sleep 30"),
        "hello",
        &limited(1_000),
    );
    assert!(matches!(outcome, Err(AgentError::TimedOut)), "{outcome:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn cancel_interrupts_the_turn() -> anyhow::Result<()> {
    let directory = std::env::temp_dir().join(format!("rexcode-codex-{}", std::process::id()));
    std::fs::create_dir_all(&directory)?;
    let script = format!(
        r#"{HANDSHAKE}
        {STARTED_TURN}
        echo '{{"method":"item/agentMessage/delta","params":{{"threadId":"t","itemId":"a","delta":"a"}}}}'
        expect '"method":"turn/interrupt"'
        printf '%s' "$line" > interrupt
        echo '{{"method":"turn/completed","params":{{"threadId":"t","turn":{{"id":"u","status":"interrupted"}}}}}}'
        "#
    );
    let mut request = PromptRequest::new("hello");
    request.working_dir = Some(directory.clone());
    let control = limited(20_000);
    let cancel = control.cancel.clone();
    let outcome = fake(&script).run(&request, &control, &mut |event| {
        if matches!(event, AgentEvent::TextDelta(_)) {
            cancel.cancel();
        }
        Ok(())
    });
    let sent = std::fs::read_to_string(directory.join("interrupt"));
    std::fs::remove_dir_all(&directory)?;
    assert!(matches!(outcome, Err(AgentError::Cancelled)), "{outcome:?}");
    let sent = sent?;
    assert!(sent.contains(r#""threadId":"t""#), "{sent}");
    assert!(sent.contains(r#""turnId":"u""#), "{sent}");
    Ok(())
}

#[test]
fn receiver_error_stops_the_run() {
    let script = format!("{HANDSHAKE}\nexec sleep 30");
    let outcome = fake(&script).run(&PromptRequest::new("hello"), &limited(20_000), &mut |_| {
        Err(anyhow::anyhow!("stop"))
    });
    assert!(matches!(outcome, Err(AgentError::Sink(_))), "{outcome:?}");
}

#[test]
fn missing_program_and_empty_prompt_are_errors() {
    let provider = CodexProvider::with_command("/nonexistent/codex", Vec::new());
    let run = |prompt: &str| {
        provider.run(
            &PromptRequest::new(prompt),
            &RunControl::default(),
            &mut |_| Ok(()),
        )
    };
    assert!(matches!(run("hello"), Err(AgentError::Spawn(_))));
    assert!(matches!(run(" "), Err(AgentError::EmptyPrompt)));
}

#[test]
fn exited_server_with_inherited_pipes_is_detected() {
    let (_, outcome) = run_script("sleep 30 & exit 1", "hello", &limited(3000));
    assert!(matches!(outcome, Err(AgentError::Failed(_))));
}
