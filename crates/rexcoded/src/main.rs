use std::process::ExitCode;

use anyhow::anyhow;
use rexcode_cli::paths;
use rexcoded::Provider;

fn main() -> ExitCode {
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rexcoded: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn start() -> anyhow::Result<()> {
    let words = std::env::args_os()
        .skip(1)
        .map(|word| {
            word.into_string()
                .map_err(|_| anyhow!("arguments must be valid UTF-8"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let provider = Provider::from_arguments(words)?;
    let runtime = paths::runtime_dir(&paths::process_environment)?;
    let state = paths::state_dir(&paths::process_environment)?;
    rexcoded::run(provider, &runtime, &state)
}
