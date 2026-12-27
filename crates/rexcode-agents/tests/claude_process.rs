//! Exercises the adapter's process handling against shell scripts that stand in
//! for Claude Code. No real provider is contacted.

use std::thread;
use std::time::{Duration, Instant};

use rexcode_agents::{AgentError, AgentEvent, ClaudeProvider, PromptRequest, Provider, RunControl};

/// The adapter's arguments become the script's positional parameters.
fn fake(script: &str) -> ClaudeProvider {
    ClaudeProvider::with_command(
        "/bin/sh",
        vec!["-c".into(), script.into(), "fake-claude".into()],
    )
}

fn run_fake(script: &str, prompt: &str, control: &RunControl) -> (String, Result<(), AgentError>) {
    let mut reply = String::new();
    let outcome = fake(script).run(&PromptRequest::new(prompt), control, &mut |event| {
        if let AgentEvent::TextDelta(text) = event {
            reply.push_str(&text);
        }
        Ok(())
    });
    (reply, outcome)
}

fn limited(milliseconds: u64) -> RunControl {
    RunControl {
        timeout: Duration::from_millis(milliseconds),
        ..RunControl::default()
    }
}

#[test]
fn prompt_is_sent_on_stdin_and_tools_are_disabled() {
    let script = r#"
        previous=unset
        disabled=no
        for argument in "$@"; do
            case "$argument" in *private-prompt*) exit 9 ;; esac
            if [ "$previous" = --tools ] && [ -z "$argument" ]; then disabled=yes; fi
            previous=$argument
        done
        [ "$disabled" = yes ] || exit 8
        [ "$(cat)" = private-prompt ] || exit 7
        echo '{"type":"result","subtype":"success","result":"ok"}'
    "#;
    let (reply, outcome) = run_fake(script, "private-prompt", &RunControl::default());
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(reply, "ok");
}

#[test]
fn large_prompt_and_output_do_not_deadlock() {
    let script = r#"
        head -c 200000 /dev/zero >&2
        cat >/dev/null
        echo '{"type":"result","subtype":"success","result":"done"}'
    "#;
    let (reply, outcome) = run_fake(script, &"x".repeat(1 << 20), &limited(20_000));
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(reply, "done");
}

#[test]
fn exit_without_a_result_reports_stderr() {
    let script = "cat >/dev/null; echo 'login required' >&2; exit 3";
    let (_, outcome) = run_fake(script, "hello", &RunControl::default());
    assert!(
        matches!(&outcome, Err(AgentError::Failed(message)) if message.contains("login required")),
        "{outcome:?}"
    );
}

#[test]
fn missing_program_is_a_spawn_error() {
    let provider = ClaudeProvider::with_command("/nonexistent/claude", Vec::new());
    let outcome = provider.run(
        &PromptRequest::new("hello"),
        &RunControl::default(),
        &mut |_| Ok(()),
    );
    assert!(matches!(outcome, Err(AgentError::Spawn(_))));
}

#[test]
fn silent_process_times_out() {
    let started = Instant::now();
    let (_, outcome) = run_fake("exec sleep 30", "hello", &limited(100));
    assert!(matches!(outcome, Err(AgentError::TimedOut)), "{outcome:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn another_thread_can_cancel_a_silent_process() {
    let control = limited(20_000);
    let cancel = control.cancel.clone();
    let canceller = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        cancel.cancel();
    });
    let (_, outcome) = run_fake("exec sleep 30", "hello", &control);
    assert!(canceller.join().is_ok());
    assert!(matches!(outcome, Err(AgentError::Cancelled)), "{outcome:?}");
}

#[test]
fn receiver_error_stops_the_run() {
    let script = r#"
        echo '{"type":"assistant","message":{"content":[{"type":"text","text":"a"}]}}'
        exec sleep 30
    "#;
    let outcome = fake(script).run(&PromptRequest::new("hello"), &limited(20_000), &mut |_| {
        Err(anyhow::anyhow!("stop"))
    });
    assert!(matches!(outcome, Err(AgentError::Sink(_))), "{outcome:?}");
}
