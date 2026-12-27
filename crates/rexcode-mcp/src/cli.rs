//! Command line parsing and execution for the `rexcode-mcp` binary.

use std::ffi::OsString;
use std::io::{self, Write};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use serde_json::{Map, Value};

use crate::{CallRequest, Client, Decision, Error, Limits, Tool, printable};

pub const USAGE: &str = "usage:
  rexcode-mcp tools [--timeout-secs N] -- COMMAND [ARG...]
  rexcode-mcp call [--timeout-secs N] [--arguments JSON_OBJECT] TOOL -- COMMAND [ARG...]

COMMAND starts a local MCP server using stdio. Each call asks for approval at
the terminal. Exit status: 0 success, 1 failure, 2 tool error, 3 not approved.";

#[derive(Debug, PartialEq)]
pub enum Action {
    Tools,
    Call {
        tool: String,
        arguments: Map<String, Value>,
    },
}

#[derive(Debug, PartialEq)]
pub struct Invocation {
    pub action: Action,
    pub timeout: Duration,
    pub program: OsString,
    pub program_arguments: Vec<OsString>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Success,
    ToolError,
    Denied,
}

/// Parses the arguments that follow the program name.
pub fn parse(words: impl IntoIterator<Item = OsString>) -> anyhow::Result<Invocation> {
    let mut words = words.into_iter();
    let action = utf8(words.next().context(USAGE)?)?;
    let mut timeout = None;
    let mut arguments = None;
    let mut tool = None;
    loop {
        let word = utf8(words.next().context(USAGE)?)?;
        match word.as_str() {
            "--" => break,
            "--timeout-secs" => {
                ensure!(timeout.is_none(), "--timeout-secs given twice");
                let value = utf8(words.next().context("--timeout-secs needs a value")?)?;
                let seconds: u64 = value.parse().context("invalid timeout")?;
                ensure!(
                    (1..=600).contains(&seconds),
                    "timeout must be 1 to 600 seconds"
                );
                timeout = Some(Duration::from_secs(seconds));
            }
            "--arguments" => {
                ensure!(arguments.is_none(), "--arguments given twice");
                let value = utf8(words.next().context("--arguments needs a value")?)?;
                let object: Map<String, Value> =
                    serde_json::from_str(&value).context("arguments must be a JSON object")?;
                arguments = Some(object);
            }
            option if option.starts_with('-') => bail!("unknown option {option}\n{USAGE}"),
            _ => ensure!(tool.replace(word).is_none(), "too many arguments\n{USAGE}"),
        }
    }
    let program = words.next().context(USAGE)?;
    let action = match (action.as_str(), tool) {
        ("tools", None) if arguments.is_none() => Action::Tools,
        ("call", Some(tool)) => Action::Call {
            tool,
            arguments: arguments.unwrap_or_default(),
        },
        _ => bail!(USAGE),
    };
    Ok(Invocation {
        action,
        timeout: timeout.unwrap_or(Limits::default().timeout),
        program,
        program_arguments: words.collect(),
    })
}

fn utf8(word: OsString) -> anyhow::Result<String> {
    word.into_string()
        .ok()
        .context("options and tool names must be valid UTF-8")
}

/// Runs one invocation, writing JSON to `output`.
pub fn run(
    invocation: Invocation,
    approve: impl FnOnce(&CallRequest<'_>) -> io::Result<Decision>,
    output: &mut impl Write,
) -> anyhow::Result<Status> {
    let mut command = Command::new(invocation.program);
    command.args(invocation.program_arguments);
    let limits = Limits {
        timeout: invocation.timeout,
        ..Limits::default()
    };
    let mut client = Client::connect(command, limits)?;
    let tools = client.list_tools()?;
    let (value, status) = match invocation.action {
        Action::Tools => {
            let definitions = tools.iter().map(Tool::definition).cloned().collect();
            (Value::Array(definitions), Status::Success)
        }
        Action::Call { tool, arguments } => {
            let tool = tools
                .iter()
                .find(|candidate| candidate.name() == tool)
                .with_context(|| format!("server has no tool named {}", printable(&tool)))?;
            match client.call_tool(tool, &arguments, approve) {
                Ok(outcome) if outcome.is_error => (outcome.result, Status::ToolError),
                Ok(outcome) => (outcome.result, Status::Success),
                Err(Error::Denied) => return Ok(Status::Denied),
                Err(error) => return Err(error.into()),
            }
        }
    };
    writeln!(output, "{}", printable(&value.to_string()))?;
    Ok(status)
}
