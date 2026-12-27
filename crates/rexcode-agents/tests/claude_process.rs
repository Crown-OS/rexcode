//! Exercises the adapter's process handling against shell scripts that stand in
//! for Claude Code. No real provider is contacted.

use std::fs;
use std::path::PathBuf;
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

/// Prints the value following `--resume`, and checks the run is still text-only.
const REPORT_SESSION: &str = r#"
    previous=unset
    session=none
    disabled=no
    for argument in "$@"; do
        [ "$argument" = --no-session-persistence ] && exit 9
        if [ "$previous" = --tools ] && [ -z "$argument" ]; then disabled=yes; fi
        if [ "$previous" = --resume ]; then session=$argument; fi
        previous=$argument
    done
    [ "$disabled" = yes ] || exit 8
    cat >/dev/null
    echo "{\"type\":\"result\",\"subtype\":\"success\",\"result\":\"$session\"}"
"#;

fn reply_of(provider: &ClaudeProvider) -> Result<String, AgentError> {
    let mut reply = String::new();
    provider.run(
        &PromptRequest::new("hello"),
        &limited(20_000),
        &mut |event| {
            if let AgentEvent::TextDelta(text) = event {
                reply.push_str(&text);
            }
            Ok(())
        },
    )?;
    Ok(reply)
}

#[test]
fn only_a_resumed_provider_passes_the_session() -> anyhow::Result<()> {
    assert_eq!(reply_of(&fake(REPORT_SESSION))?, "none");
    let resumed = fake(REPORT_SESSION).with_session("abc-123".to_owned());
    assert_eq!(reply_of(&resumed)?, "abc-123");
    Ok(())
}

#[test]
fn unsafe_session_ids_are_rejected_before_spawning() {
    for id in ["", "--dangerously-skip-permissions", "two words", "../x"] {
        let outcome = reply_of(&ClaudeProvider::resume(id.to_owned()));
        assert!(
            matches!(&outcome, Err(AgentError::Failed(message)) if message == "invalid session id"),
            "{id:?}: {outcome:?}"
        );
    }
}

/// Starts a descendant that would leave a `survived` file if not killed, then
/// marks itself `ready`.
const DESCENDANT: &str = "(sleep 2; : > survived) & : > ready";

/// A temporary working directory, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> std::io::Result<Self> {
        let path =
            std::env::temp_dir().join(format!("rexcode-claude-{}-{name}", std::process::id()));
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
fn cancellation_kills_descendants() -> anyhow::Result<()> {
    let scratch = Scratch::new("cancel")?;
    let control = limited(20_000);
    let cancel = control.cancel.clone();
    let ready = scratch.0.join("ready");
    let canceller = thread::spawn(move || {
        let limit = Instant::now() + Duration::from_secs(10);
        while !ready.exists() && Instant::now() < limit {
            thread::sleep(Duration::from_millis(10));
        }
        cancel.cancel();
    });
    let script = format!("{DESCENDANT}; wait");
    let outcome = fake(&script).run(&scratch.request(), &control, &mut |_| Ok(()));
    assert!(canceller.join().is_ok());
    assert!(matches!(outcome, Err(AgentError::Cancelled)), "{outcome:?}");
    scratch.assert_descendant_was_killed();
    Ok(())
}

#[test]
fn timeout_kills_descendants() -> anyhow::Result<()> {
    let scratch = Scratch::new("timeout")?;
    let script = format!("{DESCENDANT}; wait");
    let outcome = fake(&script).run(&scratch.request(), &limited(500), &mut |_| Ok(()));
    assert!(matches!(outcome, Err(AgentError::TimedOut)), "{outcome:?}");
    scratch.assert_descendant_was_killed();
    Ok(())
}

#[test]
fn success_cleans_up_descendants() -> anyhow::Result<()> {
    let scratch = Scratch::new("success")?;
    let script = format!(
        r#"{DESCENDANT}; cat >/dev/null; echo '{{"type":"result","subtype":"success","result":"ok"}}'"#
    );
    let outcome = fake(&script).run(&scratch.request(), &limited(20_000), &mut |_| Ok(()));
    assert!(outcome.is_ok(), "{outcome:?}");
    scratch.assert_descendant_was_killed();
    Ok(())
}

#[test]
fn a_descendant_holding_pipes_does_not_delay_an_exit() -> anyhow::Result<()> {
    let scratch = Scratch::new("exit")?;
    let script = format!("{DESCENDANT}; echo 'login required' >&2; exit 3");
    let outcome = fake(&script).run(&scratch.request(), &limited(20_000), &mut |_| Ok(()));
    assert!(
        matches!(&outcome, Err(AgentError::Failed(message)) if message.contains("login required")),
        "{outcome:?}"
    );
    scratch.assert_descendant_was_killed();
    Ok(())
}
