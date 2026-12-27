mod arguments;

use std::io::Write;
use std::process::ExitCode;

use anyhow::anyhow;
use arguments::{Action, Invocation};
use rexcode_git::{GitHub, Repository};
use serde::Serialize;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rexcode-git: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> anyhow::Result<()> {
    let words = std::env::args_os()
        .skip(1)
        .map(|word| {
            word.into_string()
                .map_err(|_| anyhow!("arguments must be valid UTF-8"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let Invocation { directory, action } = arguments::parse(words)?;
    let repository = Repository::open(directory)?;
    let github = || GitHub::new(&repository);

    match action {
        Action::Status => print(&repository.status()?),
        Action::Diff { kind, paths } => {
            std::io::stdout().write_all(&repository.diff(kind, &paths)?)?;
            Ok(())
        }
        Action::Stage { paths, expected } => print(&repository.stage(&paths, expected.as_ref())?),
        Action::Unstage { paths, expected } => {
            print(&repository.unstage(&paths, expected.as_ref())?)
        }
        Action::Commit { message, expected } => print(&repository.commit(&message, &expected)?),
        Action::Branches => print(&repository.branches()?),
        Action::CreateBranch { name, start } => {
            repository.create_branch(&name, &start)?;
            Ok(())
        }
        Action::Worktrees => print(&repository.worktrees()?),
        Action::CreateWorktree { path, branch } => {
            let path = std::path::absolute(path)?;
            repository.create_worktree(&path, &branch)?;
            print(&repository.worktrees()?)
        }
        Action::Issues { limit } => print(&github().issues(limit)?),
        Action::Issue { number } => print(&github().issue(number)?),
        Action::PullRequests { limit } => print(&github().pull_requests(limit)?),
        Action::PullRequest { number } => print(&github().pull_request(number)?),
        Action::Checks { number } => print(&github().checks(number)?),
    }
}

fn print(value: &impl Serialize) -> anyhow::Result<()> {
    writeln!(std::io::stdout(), "{}", serde_json::to_string(value)?)?;
    Ok(())
}
