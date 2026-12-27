//! Interactive attachment of the caller's terminal to a session.

use std::io::{self, IsTerminal, Read, Write};
use std::sync::mpsc;
use std::thread;

use anyhow::{Context, bail, ensure};
use rexcode_terminal::{Client, Request, Response, Size, Snapshot};
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};

/// Ctrl-].
const DETACH_KEY: u8 = 0x1d;
const POLL_MS: u64 = 100;

/// Restores the terminal's settings when dropped.
struct RawMode(Termios);

impl RawMode {
    fn enable() -> anyhow::Result<Self> {
        let original = tcgetattr(io::stdin()).context("cannot read terminal settings")?;
        let mut raw = original.clone();
        raw.make_raw();
        tcsetattr(io::stdin(), OptionalActions::Now, &raw).context("cannot enter raw mode")?;
        Ok(Self(original))
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        if let Err(error) = tcsetattr(io::stdin(), OptionalActions::Now, &self.0) {
            eprintln!("cannot restore the terminal: {error}");
        }
    }
}

enum Ending {
    Detached,
    Exited,
}

/// Shows the current screen, or replays from `from`, then follows the session.
pub(crate) fn run(client: &Client, id: &str, from: Option<u64>) -> anyhow::Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "attach needs a terminal; use `output` or `screen`"
    );
    // Fail on an unknown session before touching the terminal.
    let Response::Session(info) = client.request(&Request::Info { id: id.into() })? else {
        bail!("unexpected response");
    };
    let mut offset = from.unwrap_or(0);
    let raw = RawMode::enable()?;
    let result = follow(client, id, from.is_none(), info.epoch, &mut offset);
    drop(raw);
    match result? {
        Ending::Detached => eprintln!("\r\ndetached from {id} at offset {offset}"),
        Ending::Exited => eprintln!("\r\nsession {id} ended"),
    }
    Ok(())
}

fn follow(
    client: &Client,
    id: &str,
    mut redraw: bool,
    epoch: u64,
    offset: &mut u64,
) -> anyhow::Result<Ending> {
    let mut size = None;
    let (keys, typed) = mpsc::sync_channel::<Vec<u8>>(16);
    // Left blocked on stdin when the session ends; process exit reclaims it.
    thread::Builder::new().name("keys".into()).spawn(move || {
        let mut stdin = io::stdin().lock();
        let mut buffer = [0; 4096];
        while let Ok(count @ 1..) = stdin.read(&mut buffer) {
            if keys.send(buffer[..count].to_vec()).is_err() {
                break;
            }
        }
    })?;
    let (failures, failed) = mpsc::channel();
    let (detach, detached) = mpsc::channel();
    let sender = client.clone();
    let session = id.to_string();
    // Separate from output so that typing is not delayed by a long poll.
    thread::Builder::new().name("input".into()).spawn(move || {
        for mut data in typed {
            let stop = data.iter().position(|byte| *byte == DETACH_KEY);
            data.truncate(stop.unwrap_or(data.len()));
            if !data.is_empty() {
                let sent = sender.request(&Request::Input {
                    id: session.clone(),
                    data,
                });
                if let Err(error) = sent {
                    let _ = failures.send(error);
                }
            }
            if stop.is_some() {
                let _ = detach.send(());
                break;
            }
        }
    })?;

    let mut stdout = io::stdout().lock();
    loop {
        if detached.try_recv().is_ok() {
            return Ok(Ending::Detached);
        }
        let current = window_size();
        if current.is_some() && current != size {
            size = current;
            if let Some(size) = size {
                client.request(&Request::Resize {
                    id: id.into(),
                    size,
                })?;
            }
        }
        // After the first resize, so the snapshot matches this window.
        if redraw {
            redraw = false;
            let Response::Screen(screen) = client.request(&Request::Snapshot { id: id.into() })?
            else {
                bail!("unexpected response");
            };
            draw(&mut stdout, &screen)?;
            *offset = screen.offset;
        }
        let Response::Output(chunk) = client.request(&Request::Read {
            id: id.into(),
            from: *offset,
            wait_ms: POLL_MS,
            attached: Some(epoch),
        })?
        else {
            bail!("unexpected response");
        };
        if chunk.epoch != epoch {
            return Ok(Ending::Detached);
        }
        // A partial stream could start inside an escape sequence.
        if chunk.truncated {
            redraw = true;
            continue;
        }
        stdout.write_all(&chunk.data)?;
        stdout.flush()?;
        *offset = chunk.next();
        if chunk.data.is_empty() && chunk.closed && chunk.exit.is_some() {
            return Ok(Ending::Exited);
        }
        // Input fails normally once the program has ended.
        if chunk.exit.is_none()
            && let Ok(error) = failed.try_recv()
        {
            write!(stdout, "\r\ninput was not delivered: {error:#}\r\n")?;
        }
    }
}

fn window_size() -> Option<Size> {
    let window = tcgetwinsize(io::stdout()).ok()?;
    Size {
        rows: window.ws_row,
        cols: window.ws_col,
    }
    .validate()
    .ok()
}

fn draw(stdout: &mut impl Write, screen: &Snapshot) -> io::Result<()> {
    write!(stdout, "\x1b[0m\x1b[H\x1b[2J{}", screen.lines.join("\r\n"))?;
    write!(
        stdout,
        "\x1b[{};{}H",
        screen.cursor_row + 1,
        screen.cursor_col + 1
    )?;
    stdout.flush()
}
