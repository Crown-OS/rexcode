mod support;

use std::error::Error as StdError;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::time::Duration;

use rexcode_mcp::cli::{self, Action, Status};
use rexcode_mcp::{Decision, terminal};
use support::Server;

type TestResult = Result<(), Box<dyn StdError>>;

fn words(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

#[test]
fn parses_calls_and_rejects_bad_input() -> TestResult {
    let invocation = cli::parse(words(&[
        "call",
        "--arguments",
        r#"{"a":1}"#,
        "echo",
        "--",
        "server",
        "--flag",
    ]))?;
    assert!(
        matches!(invocation.action, Action::Call { ref tool, ref arguments }
            if tool == "echo" && arguments["a"] == 1)
    );
    assert_eq!(invocation.program, OsString::from("server"));
    assert_eq!(invocation.program_arguments, words(&["--flag"]));

    for bad in [
        &["tools", "server"][..],
        &["tools", "--"],
        &["call", "--", "server"],
        &["call", "--arguments", "[]", "echo", "--", "server"],
        &["tools", "--arguments", "{}", "--", "server"],
        &["tools", "--timeout-secs", "0", "--", "server"],
        &["call", "--yes", "echo", "--", "server"],
    ] {
        assert!(cli::parse(words(bad)).is_err(), "{bad:?}");
    }
    Ok(())
}

fn invocation(action: &[&str], server: &Server) -> anyhow::Result<cli::Invocation> {
    let mut list = words(action);
    list.push("--".into());
    list.extend(server.words());
    cli::parse(list)
}

#[test]
fn lists_tools_and_reports_denial() -> TestResult {
    let server = Server::with_tool("while :; do take; done")?;
    let mut output = Vec::new();
    let status = cli::run(
        invocation(&["tools"], &server)?,
        |_| Ok(Decision::Deny),
        &mut output,
    )?;
    assert_eq!(status, Status::Success);
    assert!(String::from_utf8(output)?.contains(r#""name":"echo""#));

    let server = Server::with_tool("while :; do take; done")?;
    let mut output = Vec::new();
    let status = cli::run(
        invocation(&["call", "echo"], &server)?,
        |_| Ok(Decision::Deny),
        &mut output,
    )?;
    assert_eq!(status, Status::Denied);
    assert!(output.is_empty());
    assert!(!server.log()?.contains("tools/call"));
    Ok(())
}

/// Runs one approval prompt, answering it with `reply`.
fn answer(reply: &[u8]) -> Result<(Decision, String), Box<dyn StdError>> {
    let server = Server::with_tool("while :; do take; done")?;
    let (mut person, mut channel) = UnixStream::pair()?;
    person.write_all(reply)?;
    let mut decision = None;
    let mut output = Vec::new();
    cli::run(
        invocation(&["call", "echo"], &server)?,
        |request| {
            let answer = terminal::confirm(&mut channel, request, Duration::from_millis(100))?;
            decision = Some(answer);
            // Stop before the call: the fake server never answers one.
            Ok(Decision::Deny)
        },
        &mut output,
    )?;
    drop(channel);
    let mut shown = String::new();
    person.read_to_string(&mut shown)?;
    Ok((decision.ok_or("not asked")?, shown))
}

#[test]
fn only_an_explicit_yes_approves() -> TestResult {
    let (decision, shown) = answer(b"y\n")?;
    assert_eq!(decision, Decision::Approve);
    assert!(shown.contains("tool: echo"), "{shown}");
    for reply in [&b"\n"[..], b"n\n", b"yes please\n", b"y", b""] {
        assert_eq!(answer(reply)?.0, Decision::Deny, "{reply:?}");
    }
    Ok(())
}

#[test]
fn binary_fails_cleanly_without_a_server() -> TestResult {
    let output = Command::new(env!("CARGO_BIN_EXE_rexcode-mcp"))
        .args(["tools", "--", "/nonexistent/server"])
        .output()?;
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8(output.stderr)?.contains("could not start the server"));
    Ok(())
}
