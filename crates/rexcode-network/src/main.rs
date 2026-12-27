use std::process::ExitCode;

fn main() -> ExitCode {
    match rexcode_network::cli::run(std::env::args().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rexcode-network: {error:#}");
            ExitCode::FAILURE
        }
    }
}
