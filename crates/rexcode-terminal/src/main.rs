//! The `rexcode-terminal` server and command line client.

mod attach;

use std::io::{self, Read, Write};
use std::path::PathBuf;

use anyhow::{Context, bail, ensure};
use rexcode_terminal::{
    Client, Exit, MAX_INPUT_BYTES, Manager, Request, Response, Server, SessionInfo, Size,
    SpawnSpec, runtime_dir,
};

const USAGE: &str = "usage: rexcode-terminal <command>
  serve
  spawn [--cwd DIR] [--rows N] [--cols N] [--env NAME=VALUE]... [-- PROGRAM [ARG]...]
  list
  attach ID [--from OFFSET]      Ctrl-] detaches
  detach ID                      detach every attached client
  input ID [--enter] TEXT        TEXT of - reads standard input
  output ID [--from OFFSET] [--wait-ms N]
  screen ID
  resize ID ROWS COLS
  kill ID                        end processes, keep output
  remove ID                      end processes, discard the session
  shutdown                       end all sessions and stop the server";

fn main() -> anyhow::Result<()> {
    let arguments: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|argument| {
            argument
                .into_string()
                .ok()
                .context("arguments must be UTF-8")
        })
        .collect::<anyhow::Result<_>>()?;
    let Some((command, rest)) = arguments.split_first() else {
        bail!(USAGE);
    };
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    if matches!(command.as_str(), "help" | "--help" | "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let directory = runtime_dir()?;
    if command == "serve" {
        ensure!(rest.is_empty(), USAGE);
        return Server::bind(&directory, Manager::default())?.serve();
    }
    let client = Client::new(&directory);
    let request = match (command.as_str(), rest.as_slice()) {
        ("attach", [id]) => return attach::run(&client, id, None),
        ("attach", [id, "--from", from]) => {
            return attach::run(&client, id, Some(number(from)?));
        }
        ("output", [id, options @ ..]) => return output(&client, id, options),
        ("spawn", options) => Request::Spawn {
            spec: spawn_spec(options)?,
        },
        ("list", []) => Request::List,
        ("detach", [id]) => Request::Detach { id: (*id).into() },
        ("input", [id, "-"]) => return input_from_stdin(&client, id),
        ("input", [id, "--enter", text]) => Request::Input {
            id: (*id).into(),
            data: format!("{text}\r").into_bytes(),
        },
        ("input", [id, text]) => Request::Input {
            id: (*id).into(),
            data: text.as_bytes().to_vec(),
        },
        ("screen", [id]) => Request::Snapshot { id: (*id).into() },
        ("resize", [id, rows, cols]) => Request::Resize {
            id: (*id).into(),
            size: Size {
                rows: number(rows)?,
                cols: number(cols)?,
            },
        },
        ("kill", [id]) => Request::Kill { id: (*id).into() },
        ("remove", [id]) => Request::Remove { id: (*id).into() },
        ("shutdown", []) => Request::Shutdown,
        _ => bail!(USAGE),
    };
    match client.request(&request)? {
        Response::Done => {}
        Response::Session(info) => println!("{}", info.id),
        Response::Sessions(sessions) => sessions.iter().for_each(describe),
        Response::Screen(screen) => screen.lines.iter().for_each(|line| println!("{line}")),
        Response::Output(_) | Response::Error(_) => bail!("unexpected response"),
    }
    Ok(())
}

fn number<Number: std::str::FromStr>(text: &str) -> anyhow::Result<Number> {
    text.parse()
        .ok()
        .with_context(|| format!("invalid number: {text}"))
}

fn spawn_spec(mut options: &[&str]) -> anyhow::Result<SpawnSpec> {
    let mut cwd = None;
    let mut size = Size::default();
    let mut env = Vec::new();
    let mut command: Vec<String> = Vec::new();
    loop {
        options = match options {
            [] => break,
            ["--", program @ ..] => {
                command = program.iter().map(|part| (*part).into()).collect();
                break;
            }
            ["--cwd", value, rest @ ..] => {
                cwd = Some(PathBuf::from(value));
                rest
            }
            ["--rows", value, rest @ ..] => {
                size.rows = number(value)?;
                rest
            }
            ["--cols", value, rest @ ..] => {
                size.cols = number(value)?;
                rest
            }
            ["--env", value, rest @ ..] => {
                let (name, value) = value.split_once('=').context("--env needs NAME=VALUE")?;
                env.push((name.into(), value.into()));
                rest
            }
            _ => bail!(USAGE),
        };
    }
    if command.is_empty() {
        command.push(std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()));
    }
    let current = std::env::current_dir().context("cannot find the current directory")?;
    Ok(SpawnSpec {
        command,
        // Relative paths are relative to the client, not the server.
        cwd: cwd.map_or_else(|| current.clone(), |path| current.join(path)),
        env,
        size,
    })
}

fn describe(info: &SessionInfo) {
    let status = match info.exit {
        None => "running".to_string(),
        Some(Exit {
            code: Some(code), ..
        }) => format!("exit {code}"),
        Some(Exit {
            signal: Some(signal),
            ..
        }) => format!("signal {signal}"),
        Some(_) => "ended".to_string(),
    };
    println!(
        "{}\t{status}\t{}x{}\t{}\t{:?}",
        info.id,
        info.size.rows,
        info.size.cols,
        info.cwd.display(),
        info.command
    );
}

fn input_from_stdin(client: &Client, id: &str) -> anyhow::Result<()> {
    let mut stdin = io::stdin().lock();
    let mut buffer = vec![0; MAX_INPUT_BYTES];
    loop {
        let count = stdin.read(&mut buffer)?;
        if count == 0 {
            return Ok(());
        }
        client.request(&Request::Input {
            id: id.into(),
            data: buffer[..count].to_vec(),
        })?;
    }
}

/// Writes raw output to stdout and the next offset to stderr.
fn output(client: &Client, id: &str, mut options: &[&str]) -> anyhow::Result<()> {
    let mut from = 0;
    let mut wait_ms = 0;
    loop {
        options = match options {
            [] => break,
            ["--from", value, rest @ ..] => {
                from = number(value)?;
                rest
            }
            ["--wait-ms", value, rest @ ..] => {
                wait_ms = number(value)?;
                rest
            }
            _ => bail!(USAGE),
        };
    }
    // Stop at the end present now, so a busy program cannot keep this running.
    let Response::Session(info) = client.request(&Request::Info { id: id.into() })? else {
        bail!("unexpected response");
    };
    let mut stdout = io::stdout().lock();
    loop {
        let Response::Output(chunk) = client.request(&Request::Read {
            id: id.into(),
            from,
            wait_ms,
            attached: None,
        })?
        else {
            bail!("unexpected response");
        };
        if chunk.truncated {
            eprintln!("output before offset {} was discarded", chunk.offset);
        }
        stdout.write_all(&chunk.data)?;
        from = chunk.next();
        if chunk.data.is_empty() || from >= info.end {
            break;
        }
    }
    stdout.flush()?;
    eprintln!("next offset {from}");
    Ok(())
}
