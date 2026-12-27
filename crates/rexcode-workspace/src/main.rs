use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::Duration;

use anyhow::{Context, anyhow, bail, ensure};
use rexcode_workspace::actions::{self, Approvals};
use rexcode_workspace::preview::Preview;
use rexcode_workspace::{Error, MAX_FILE_BYTES, Revision, SearchOptions, Workspace};
use serde::Serialize;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

const USAGE: &str = "usage:
  rexcode-workspace ROOT list [PATH]
  rexcode-workspace ROOT search [--ignore-case] [--] QUERY
  rexcode-workspace ROOT read PATH
  rexcode-workspace ROOT save PATH (--new | REVISION) < CONTENTS
  rexcode-workspace ROOT watch [PATH]
  rexcode-workspace ROOT actions
  rexcode-workspace ROOT approve NAME DIGEST
  rexcode-workspace ROOT revoke NAME
  rexcode-workspace ROOT run NAME
  rexcode-workspace preview (status | open) URL";

/// Exit status for a save that lost to another change.
const CONFLICT: u8 = 2;
const WATCH_INTERVAL: Duration = Duration::from_millis(500);

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("rexcode-workspace: {error:#}");
            match error.downcast_ref::<Error>() {
                Some(Error::Conflict { .. }) => ExitCode::from(CONFLICT),
                _ => ExitCode::FAILURE,
            }
        }
    }
}

fn run() -> anyhow::Result<ExitCode> {
    let mut words = std::env::args_os().skip(1);
    // The root may be any path. Everything after it must be UTF-8.
    let first = words.next().context(USAGE)?;
    let words = words
        .map(|word| {
            word.into_string()
                .map_err(|_| anyhow!("arguments must be valid UTF-8"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let words: Vec<&str> = words.iter().map(String::as_str).collect();

    if first == "preview" {
        return preview(&words);
    }
    let workspace = Workspace::open(&first).context("cannot open the project root")?;
    match words.as_slice() {
        ["list"] => print(&workspace.list("")?)?,
        ["list", path] => print(&workspace.list(path)?)?,
        ["search", "--", query] => {
            print(&workspace.search(query, SearchOptions::default())?)?;
        }
        ["search", "--ignore-case", "--", query] => {
            print(&workspace.search(query, SearchOptions { ignore_case: true })?)?;
        }
        ["search", "--ignore-case", query] => {
            print(&workspace.search(query, SearchOptions { ignore_case: true })?)?;
        }
        ["search", query] if !query.starts_with("--") => {
            print(&workspace.search(query, SearchOptions::default())?)?;
        }
        ["read", path] => print(&workspace.read(path)?)?,
        ["save", path, expected] => {
            let expected = match *expected {
                "--new" => None,
                text => Some(text.parse::<Revision>().map_err(|error| anyhow!(error))?),
            };
            print(&workspace.save(path, &stdin_text()?, expected.as_ref())?)?;
        }
        ["watch"] => watch(&workspace, "")?,
        ["watch", path] => watch(&workspace, path)?,
        ["actions"] => list_actions(&workspace)?,
        ["approve", name, digest] => {
            let digest = digest.parse::<Revision>().map_err(|error| anyhow!(error))?;
            approvals(&workspace)?.approve(&workspace, name, &digest)?;
        }
        ["revoke", name] => approvals(&workspace)?.revoke(&workspace, name)?,
        ["run", name] => return run_action(&workspace, name),
        _ => bail!(USAGE),
    }
    Ok(ExitCode::SUCCESS)
}

fn print(value: &impl Serialize) -> anyhow::Result<()> {
    let mut output = std::io::stdout().lock();
    writeln!(output, "{}", serde_json::to_string(value)?)?;
    Ok(())
}

fn stdin_text() -> anyhow::Result<String> {
    let mut text = String::new();
    std::io::stdin()
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_string(&mut text)
        .context("cannot read contents from standard input")?;
    ensure!(
        text.len() <= MAX_FILE_BYTES,
        "contents are over the size limit"
    );
    Ok(text)
}

fn watch(workspace: &Workspace, path: &str) -> anyhow::Result<()> {
    let mut watcher = workspace.watch(path)?;
    eprintln!("watching");
    loop {
        thread::sleep(WATCH_INTERVAL);
        for change in watcher.poll()? {
            print(&change)?;
        }
    }
}

/// Approvals live in user state, never in the project.
fn approvals(workspace: &Workspace) -> anyhow::Result<Approvals> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let state = absolute("XDG_STATE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local/state")))
        .context("set XDG_STATE_HOME or HOME to an absolute path")?;
    Ok(Approvals::open(state.join("rexcode/approvals"), workspace)?)
}

fn list_actions(workspace: &Workspace) -> anyhow::Result<()> {
    #[derive(Serialize)]
    struct Listed {
        #[serde(flatten)]
        action: actions::Action,
        digest: Revision,
        approved: bool,
    }

    let approvals = approvals(workspace)?;
    let listed = actions::load(workspace)?
        .into_iter()
        .map(|action| -> rexcode_workspace::Result<Listed> {
            Ok(Listed {
                digest: action.digest()?,
                approved: approvals.is_approved(workspace, &action)?,
                action,
            })
        })
        .collect::<rexcode_workspace::Result<Vec<_>>>()?;
    print(&listed)
}

fn run_action(workspace: &Workspace, name: &str) -> anyhow::Result<ExitCode> {
    let approvals = approvals(workspace)?;
    let cancel = Arc::new(AtomicBool::new(false));
    // The action has its own process group, so terminal signals stop here.
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        signal_hook::flag::register(signal, Arc::clone(&cancel))?;
    }
    let report = actions::run(workspace, &approvals, name, &cancel)?;
    print(&report)?;
    Ok(if report.succeeded() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn preview(words: &[&str]) -> anyhow::Result<ExitCode> {
    #[derive(Serialize)]
    struct Status<'a> {
        url: &'a str,
        listening: bool,
    }

    match words {
        ["status", url] => {
            let preview = Preview::parse(url)?;
            print(&Status {
                url,
                listening: preview.is_listening(),
            })?;
        }
        ["open", url] => Preview::parse(url)?.open()?,
        _ => bail!(USAGE),
    }
    Ok(ExitCode::SUCCESS)
}
