use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use rexcode_teams::{Config, Plan, Review, RunStatus, State, Team};

mod workflow_cli;

const USAGE: &str = "usage: rexcode-team [--repo DIR] [--state-dir DIR] [--claude PROGRAM] \
[--codex PROGRAM] [--catalog FILE] plan FILE | approve RUN DIGEST | run RUN | resume RUN | status RUN | \
accept RUN REVISION | cancel RUN | workflow ...";

struct Arguments {
    repo: PathBuf,
    repo_explicit: bool,
    state_dir: Option<PathBuf>,
    catalog: Option<PathBuf>,
    claude: OsString,
    codex: OsString,
    command: Vec<String>,
}

fn parse() -> Option<Arguments> {
    let mut parsed = Arguments {
        repo: PathBuf::from("."),
        repo_explicit: false,
        state_dir: None,
        catalog: None,
        claude: "claude".into(),
        codex: "codex".into(),
        command: Vec::new(),
    };
    let mut arguments = env::args_os().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.to_str()? {
            "--repo" => {
                parsed.repo = arguments.next()?.into();
                parsed.repo_explicit = true;
            }
            "--state-dir" => parsed.state_dir = Some(arguments.next()?.into()),
            "--catalog" => parsed.catalog = Some(arguments.next()?.into()),
            "--claude" => parsed.claude = arguments.next()?,
            "--codex" => parsed.codex = arguments.next()?,
            word => parsed.command.push(word.to_owned()),
        }
    }
    Some(parsed)
}

fn default_state_dir() -> Result<PathBuf> {
    let base = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .context("set --state-dir, XDG_STATE_HOME or HOME")?;
    Ok(base.join("rexcode/teams"))
}

fn print_review(label: &str, review: &Review) {
    if review.findings.is_empty() {
        return;
    }
    let pending = if review.passes() {
        ""
    } else {
        " (awaiting accept)"
    };
    println!("findings for {label} at {}{pending}", review.revision);
    for finding in &review.findings {
        // Debug formatting keeps agent text from controlling the terminal.
        println!(
            "  {:?} {:?}\n    reproduce: {:?}\n    impact: {:?}",
            finding.severity, finding.file, finding.reproduction, finding.impact
        );
    }
}

fn print(state: &State) {
    println!("run {}\nstatus {:?}", state.id, state.status);
    println!("target {} at {}", state.target, state.base);
    println!("digest {}", state.digest);
    if let Some(message) = &state.message {
        println!("message {message:?}");
    }
    print_review("plan", &state.plan_review);
    for task in &state.plan.tasks {
        println!("task {} files {:?}", task.id, task.files);
        println!("  depends on {:?}", task.depends_on);
        for check in &task.checks {
            println!("  check {check:?}");
        }
        let Some(progress) = state.tasks.get(&task.id) else {
            continue;
        };
        println!("  status {:?}", progress.status);
        if let Some(revision) = &progress.revision {
            println!("  revision {revision}");
        }
        if let Some(path) = &progress.worktree {
            println!("  worktree {}", path.display());
        }
        if let Some(error) = &progress.error {
            println!("  error {error:?}");
        }
        if let Some(review) = &progress.review {
            print_review(&task.id, review);
        }
    }
    for check in &state.plan.checks {
        println!("combined check {check:?}");
    }
    if let Some(integration) = &state.integration {
        println!("integration {}", integration.revision);
        if let Some(review) = &integration.review {
            print_review("integration", review);
        }
    }
}

fn execute(arguments: Arguments) -> Result<Option<ExitCode>> {
    let state_dir = match arguments.state_dir {
        Some(dir) => dir,
        None => default_state_dir()?,
    };
    let catalog = arguments
        .catalog
        .or_else(|| env::var_os("REXCODE_WORKFLOW_CATALOG").map(PathBuf::from));
    let team = Team::new(Config {
        state_dir,
        claude: vec![arguments.claude],
        codex: vec![arguments.codex],
    });
    let words: Vec<&str> = arguments.command.iter().map(String::as_str).collect();
    if let ["workflow", command @ ..] = words.as_slice() {
        let catalog = match catalog {
            Some(path) => path,
            None => default_state_dir()?
                .parent()
                .context("missing Rexcode state directory")?
                .join("workflows.json"),
        };
        return workflow_cli::execute(
            &team,
            arguments.repo_explicit.then_some(arguments.repo.as_path()),
            &catalog,
            command,
        )
        .map(Some);
    }
    let mut code = ExitCode::SUCCESS;
    let state = match words.as_slice() {
        ["plan", file] => {
            let bytes = fs::read(file).with_context(|| format!("could not read {file}"))?;
            team.plan(&arguments.repo, Plan::parse(&bytes)?)?
        }
        ["approve", run, digest] => team.approve(run, digest)?,
        ["run" | "resume", run] => {
            let state = team.run(run)?;
            if state.status != RunStatus::Integrated {
                code = ExitCode::from(3);
            }
            state
        }
        ["status", run] => team.status(run)?,
        ["accept", run, revision] => team.accept(run, revision)?,
        ["cancel", run] => team.cancel(run)?,
        _ => return Ok(None),
    };
    print(&state);
    Ok(Some(code))
}

fn main() -> ExitCode {
    let outcome = parse().map(execute).unwrap_or(Ok(None));
    match outcome {
        Ok(Some(code)) => code,
        Ok(None) => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
        Err(error) => {
            eprintln!("rexcode-team: {error:#}");
            ExitCode::FAILURE
        }
    }
}
