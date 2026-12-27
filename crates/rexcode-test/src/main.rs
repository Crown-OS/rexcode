use std::{io, process::ExitCode};

/// Exit status: 0 passed, 1 captures differ, 2 the comparison could not run.
fn main() -> ExitCode {
    match rexcode_test::cli::run(std::env::args_os().skip(1), &mut io::stdout().lock()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("rexcode-compare: {error}");
            ExitCode::from(2)
        }
    }
}
