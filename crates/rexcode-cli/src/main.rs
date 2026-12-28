use std::io::Write;
use std::process::ExitCode;

use anyhow::anyhow;
use rexcode_cli::Client;
use rexcode_cli::arguments::{self, Invocation};
use rexcode_cli::request;
use rexcode_protocol::{Request, Response};

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("rexcode-cli: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> anyhow::Result<ExitCode> {
    let words = std::env::args_os()
        .skip(1)
        .map(|word| {
            word.into_string()
                .map_err(|_| anyhow!("arguments must be valid UTF-8"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let request = build(arguments::parse(words)?)?;
    let response = Client::from_environment()?.send(&request)?;
    writeln!(std::io::stdout(), "{}", serde_json::to_string(&response)?)?;
    Ok(match response {
        Response::Error(_) => ExitCode::FAILURE,
        _ => ExitCode::SUCCESS,
    })
}

/// IDs are reported before sending so that a failed attempt can be retried.
fn build(invocation: Invocation) -> anyhow::Result<Request> {
    match invocation {
        Invocation::Create {
            command_id,
            title,
            binding,
        } => {
            let command = command_id.map_or_else(request::new_command_id, Ok)?;
            let conversation = request::created_conversation(command)?;
            eprintln!("command_id={command} conversation_id={conversation}");
            match binding {
                Some(binding) => request::create_bound_conversation(command, title, binding),
                None => request::create_conversation(command, title),
            }
        }
        Invocation::Send {
            command_id,
            conversation,
            text,
        } => {
            let command = command_id.map_or_else(request::new_command_id, Ok)?;
            eprintln!("command_id={command}");
            request::send_message(command, conversation, text)
        }
        Invocation::Replay {
            conversation,
            after,
        } => Ok(request::replay(conversation, after)),
    }
}
