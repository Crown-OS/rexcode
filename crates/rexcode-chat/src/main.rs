use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow};
use rexcode_chat::{ChatStore, arguments};
use rexcode_cli::{Client, paths};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rexcode-chat: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let words = std::env::args_os()
        .skip(1)
        .map(|word| {
            word.into_string()
                .map_err(|_| anyhow!("arguments must be valid UTF-8"))
        })
        .collect::<Result<Vec<_>>>()?;
    let state = paths::state_dir(&paths::process_environment)?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&state)
        .with_context(|| format!("cannot create {}", state.display()))?;
    let mut store = ChatStore::open(state.join("chat.sqlite3"))?;
    // Local commands work without a runtime directory or a running daemon.
    let client = match Client::from_environment() {
        Ok(client) => client,
        Err(_) => Client::new("/nonexistent/rexcode.sock"),
    };
    arguments::run(words, &mut store, &client, &mut std::io::stdout())
}
