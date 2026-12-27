use std::process::ExitCode;

use rexcode_mcp::cli::{self, Status};
use rexcode_mcp::{printable, terminal};

fn main() -> ExitCode {
    let result = cli::parse(std::env::args_os().skip(1)).and_then(|invocation| {
        cli::run(invocation, terminal::approve, &mut std::io::stdout().lock())
    });
    match result {
        Ok(Status::Success) => ExitCode::SUCCESS,
        Ok(Status::ToolError) => ExitCode::from(2),
        Ok(Status::Denied) => {
            eprintln!("rexcode-mcp: call was not approved");
            ExitCode::from(3)
        }
        Err(error) => {
            // Escaped line by line, which keeps the usage text readable.
            for line in format!("rexcode-mcp: {error:#}").lines() {
                eprintln!("{}", printable(line));
            }
            ExitCode::FAILURE
        }
    }
}
