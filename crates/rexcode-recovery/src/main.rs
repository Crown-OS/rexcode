use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};
use rexcode_cli::paths;
use rexcode_recovery::Migration;

const USAGE: &str = "usage: rexcode-recovery [--state-dir DIR] COMMAND

  backup FILE    write a verified backup to a new file
  verify FILE    check that a backup can be restored
  restore FILE   replace the journal with a backup (stop rexcoded first)
  migrate        upgrade the journal schema (stop rexcoded first)

restore and migrate keep the previous journal in a rollback directory.
Commands accepted after a restored backup was made are forgotten and may run
again if a client resends them.";

fn main() -> ExitCode {
    match run(std::env::args_os().skip(1)) {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("rexcode-recovery: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: impl IntoIterator<Item = OsString>) -> Result<String> {
    let mut arguments = arguments.into_iter();
    let mut command = arguments.next().context(USAGE)?;
    let mut state_dir = None;
    if command == "--state-dir" {
        state_dir = Some(PathBuf::from(arguments.next().context(USAGE)?));
        command = arguments.next().context(USAGE)?;
    }
    let file = arguments.next().map(PathBuf::from);
    ensure!(arguments.next().is_none(), USAGE);
    let state_dir = || match state_dir {
        Some(directory) => Ok(directory),
        None => paths::state_dir(&paths::process_environment),
    };

    match (command.to_str(), file) {
        (Some("backup"), Some(file)) => {
            rexcode_recovery::backup(&state_dir()?, &file)?;
            Ok(format!("backup written to {}", file.display()))
        }
        (Some("verify"), Some(file)) => {
            rexcode_recovery::verify(&file)?;
            Ok(format!("{} is restorable", file.display()))
        }
        (Some("restore"), Some(file)) => {
            let rollback = rexcode_recovery::restore(&state_dir()?, &file)?;
            Ok(match rollback {
                Some(kept) => format!("restored; previous journal kept in {}", kept.display()),
                None => "restored; there was no previous journal".to_owned(),
            })
        }
        (Some("migrate"), None) => Ok(match rexcode_recovery::migrate(&state_dir()?)? {
            Migration::AlreadyCurrent => "the journal schema is current".to_owned(),
            Migration::Upgraded { from, rollback } => format!(
                "upgraded from schema {from}; previous journal kept in {}",
                rollback.display()
            ),
        }),
        _ => bail!(USAGE),
    }
}
