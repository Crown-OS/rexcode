mod support;

use std::error::Error as StdError;
use std::time::{Duration, Instant};

use rexcode_mcp::{CallRequest, Client, Decision, Error, Limits};
use serde_json::{Map, Value, json};
use support::{INITIALIZED, Server};

type TestResult = Result<(), Box<dyn StdError>>;

fn limits(timeout: Duration) -> Limits {
    Limits {
        timeout,
        ..Limits::default()
    }
}

const NORMAL: Duration = Duration::from_secs(10);
const SHORT: Duration = Duration::from_secs(1);

fn approve(_: &CallRequest<'_>) -> std::io::Result<Decision> {
    Ok(Decision::Approve)
}

fn text_arguments(text: &str) -> Map<String, Value> {
    Map::from_iter([("text".to_owned(), json!(text))])
}

#[test]
fn discovers_pages_and_sends_an_approved_call() -> TestResult {
    let server = Server::new(&format!(
        r#"
take; say '{INITIALIZED}'; take
take
say '{{"jsonrpc":"2.0","method":"notifications/message","params":{{}}}}'
say '{{"jsonrpc":"2.0","id":"p","method":"ping"}}'
take
say '{{"jsonrpc":"2.0","id":2,"result":{{"tools":[{{"name":"one","inputSchema":{{}}}}],"nextCursor":"next"}}}}'
take
say '{{"jsonrpc":"2.0","id":3,"result":{{"tools":[{{"name":"two","inputSchema":{{}}}}]}}}}'
take
say '{{"jsonrpc":"2.0","id":4,"result":{{"content":[],"isError":true}}}}'
"#
    ))?;
    let mut client = Client::connect(server.command(), limits(NORMAL))?;
    let tools = client.list_tools()?;
    assert_eq!(
        tools.iter().map(|tool| tool.name()).collect::<Vec<_>>(),
        ["one", "two"]
    );

    let mut asked = 0;
    let outcome = client.call_tool(&tools[1], &text_arguments("hello"), |request| {
        asked += 1;
        assert_eq!(request.tool.name(), "two");
        assert_eq!(request.arguments["text"], "hello");
        Ok(Decision::Approve)
    })?;
    assert_eq!(asked, 1);
    assert!(outcome.is_error);
    drop(client);

    let log = server.log()?;
    assert!(log.contains(r#""id":"p""#), "{log}");
    assert!(log.contains(r#""cursor":"next""#), "{log}");
    assert!(log.contains(r#""arguments":{"text":"hello"}"#), "{log}");
    Ok(())
}

#[test]
fn unapproved_calls_are_never_sent() -> TestResult {
    let server = Server::with_tool("while :; do take; done")?;
    let mut client = Client::connect(server.command(), limits(NORMAL))?;
    let tools = client.list_tools()?;

    let denied = client.call_tool(&tools[0], &Map::new(), |_| Ok(Decision::Deny));
    assert!(matches!(denied, Err(Error::Denied)));
    let failed = client.call_tool(&tools[0], &Map::new(), |_| {
        Err(std::io::Error::other("no terminal"))
    });
    assert!(matches!(failed, Err(Error::Approval(_))));
    drop(client);

    assert!(!server.log()?.contains("tools/call"));
    Ok(())
}

#[test]
fn server_errors_leave_the_connection_usable() -> TestResult {
    let server = Server::with_tool(
        r#"
take; say '{"jsonrpc":"2.0","id":3,"error":{"code":-32602,"message":"bad"}}'
take; say '{"jsonrpc":"2.0","id":4,"result":{"content":[]}}'
"#,
    )?;
    let mut client = Client::connect(server.command(), limits(NORMAL))?;
    let tools = client.list_tools()?;

    let first = client.call_tool(&tools[0], &Map::new(), approve);
    assert!(matches!(first, Err(Error::Server { code: -32602, .. })));
    assert!(!client.call_tool(&tools[0], &Map::new(), approve)?.is_error);
    Ok(())
}

#[test]
fn silent_server_times_out() -> TestResult {
    let server = Server::new("exec sleep 30")?;
    let start = Instant::now();
    let result = Client::connect(server.command(), limits(Duration::from_millis(200)));
    assert!(matches!(result, Err(Error::Timeout)));
    assert!(start.elapsed() < Duration::from_secs(10));
    Ok(())
}

#[test]
fn timed_out_call_is_unresolved_cancelled_and_final() -> TestResult {
    let server = Server::with_tool("while :; do take; done")?;
    let mut client = Client::connect(server.command(), limits(SHORT))?;
    let tools = client.list_tools()?;

    let result = client.call_tool(&tools[0], &Map::new(), |_| Ok(Decision::Approve));
    assert!(
        matches!(result, Err(Error::Unresolved(ref cause)) if matches!(**cause, Error::Timeout))
    );
    let next = client.call_tool(&tools[0], &Map::new(), |_| Ok(Decision::Approve));
    assert!(matches!(next, Err(Error::Broken)));
    drop(client);

    assert!(server.log()?.contains("notifications/cancelled"));
    Ok(())
}

#[test]
fn server_that_stops_reading_cannot_block_a_write() -> TestResult {
    let server = Server::with_tool("exec sleep 30")?;
    let mut client = Client::connect(server.command(), limits(SHORT))?;
    let tools = client.list_tools()?;
    // Larger than a pipe buffer.
    let arguments = text_arguments(&"x".repeat(512 * 1024));

    let result = client.call_tool(&tools[0], &arguments, |_| Ok(Decision::Approve));
    assert!(matches!(result, Err(Error::Unresolved(_))));
    Ok(())
}

#[test]
fn oversized_arguments_are_refused_before_approval() -> TestResult {
    let server = Server::with_tool("while :; do take; done")?;
    let mut client = Client::connect(server.command(), limits(NORMAL))?;
    let tools = client.list_tools()?;
    let arguments = text_arguments(&"x".repeat(2 * 1024 * 1024));

    let result = client.call_tool(&tools[0], &arguments, |_| {
        Err(std::io::Error::other("must not be asked"))
    });
    assert!(matches!(result, Err(Error::TooLarge)));
    Ok(())
}

#[test]
fn oversized_message_is_refused() -> TestResult {
    // Never ends its line.
    let server = Server::new("while :; do printf '%01000d' 0; done")?;
    let limits = Limits {
        max_message_bytes: 4096,
        ..limits(NORMAL)
    };
    let result = Client::connect(server.command(), limits);
    assert!(matches!(result, Err(Error::TooLarge)));
    Ok(())
}

#[test]
fn exit_reports_the_end_of_stderr() -> TestResult {
    let server = Server::new("take; echo 'missing token' >&2; exit 3")?;
    let result = Client::connect(server.command(), limits(NORMAL));
    assert!(matches!(result, Err(Error::Closed { stderr }) if stderr == "missing token"));
    Ok(())
}

#[test]
fn duplicate_tool_names_are_rejected() -> TestResult {
    let server = Server::new(&format!(
        r#"
take; say '{INITIALIZED}'; take; take
say '{{"jsonrpc":"2.0","id":2,"result":{{"tools":[{{"name":"a","inputSchema":{{}}}},{{"name":"a","inputSchema":{{}}}}]}}}}'
"#
    ))?;
    let mut client = Client::connect(server.command(), limits(NORMAL))?;
    assert!(matches!(client.list_tools(), Err(Error::Protocol(_))));
    Ok(())
}
