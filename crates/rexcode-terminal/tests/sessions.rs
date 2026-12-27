//! Sessions running real shells in real PTYs.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use rexcode_terminal::{Exit, Limits, Manager, Session, Size, SpawnSpec};

const DEADLINE: Duration = Duration::from_secs(10);

fn shell(script: &str) -> SpawnSpec {
    SpawnSpec {
        command: vec!["/bin/sh".into(), "-c".into(), script.into()],
        cwd: PathBuf::from("/"),
        env: Vec::new(),
        size: Size::default(),
    }
}

/// Reads from the start until the output contains `needle`.
fn output_containing(session: &Session, needle: &str) -> anyhow::Result<String> {
    let deadline = Instant::now() + DEADLINE;
    let mut bytes = Vec::new();
    let mut from = 0;
    loop {
        let chunk = session.read(from, Duration::from_millis(100), None)?;
        from = chunk.next();
        bytes.extend(chunk.data);
        let text = String::from_utf8_lossy(&bytes);
        if text.contains(needle) {
            return Ok(text.into_owned());
        }
        ensure!(Instant::now() < deadline, "no {needle:?} in {text:?}");
    }
}

fn exit_of(session: &Session) -> anyhow::Result<Exit> {
    let deadline = Instant::now() + DEADLINE;
    loop {
        if let Some(exit) = session.info().exit {
            return Ok(exit);
        }
        ensure!(Instant::now() < deadline, "the process did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn running(pid: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z'))
    })
}

#[test]
fn reports_output_and_exit_status() -> anyhow::Result<()> {
    let manager = Manager::default();
    let session = manager.spawn(shell("echo hello; exit 7"))?;
    output_containing(&session, "hello")?;
    assert_eq!(
        exit_of(&session)?,
        Exit {
            code: Some(7),
            signal: None
        }
    );
    // Replay remains available after exit.
    output_containing(&session, "hello")?;
    Ok(())
}

#[test]
fn passes_directory_and_environment() -> anyhow::Result<()> {
    let manager = Manager::default();
    let mut spec = shell("echo \"$MARK:$TERM:$(pwd)\"");
    spec.env.push(("MARK".into(), "set".into()));
    let session = manager.spawn(spec)?;
    output_containing(&session, "set:xterm-256color:/")?;
    Ok(())
}

#[test]
fn delivers_input() -> anyhow::Result<()> {
    let manager = Manager::default();
    let session = manager.spawn(shell("stty -echo; echo ready; read line; echo got:$line"))?;
    output_containing(&session, "ready")?;
    session.input(b"words\r")?;
    output_containing(&session, "got:words")?;
    Ok(())
}

#[test]
fn resizes_the_pty_and_the_screen() -> anyhow::Result<()> {
    let manager = Manager::default();
    let session = manager.spawn(shell("echo ready; read line; stty size"))?;
    output_containing(&session, "ready")?;
    session.resize(Size {
        rows: 33,
        cols: 101,
    })?;
    session.input(b"\r")?;
    output_containing(&session, "33 101")?;
    assert_eq!(session.snapshot().lines.len(), 33);
    assert!(session.resize(Size { rows: 0, cols: 80 }).is_err());
    Ok(())
}

#[test]
fn answers_terminal_queries_when_detached() -> anyhow::Result<()> {
    let manager = Manager::default();
    let session = manager.spawn(shell(
        "stty raw -echo; printf 'ready\\033[6n'; dd bs=1 count=6 2>/dev/null | od -An -c",
    ))?;
    let output = output_containing(&session, "R")?;
    output_containing(&session, "033").with_context(|| output)?;
    Ok(())
}

#[test]
fn bounds_replay_and_marks_the_gap() -> anyhow::Result<()> {
    let manager = Manager::new(Limits {
        replay_bytes: 8,
        ..Limits::default()
    });
    let session = manager.spawn(shell("printf 0123456789abcdef"))?;
    exit_of(&session)?;
    let deadline = Instant::now() + DEADLINE;
    while !session.read(0, Duration::ZERO, None)?.closed {
        ensure!(Instant::now() < deadline, "output did not close");
        std::thread::sleep(Duration::from_millis(10));
    }
    let chunk = session.read(0, Duration::ZERO, None)?;
    assert!(chunk.truncated);
    assert_eq!((chunk.offset, chunk.data.as_slice()), (8, &b"89abcdef"[..]));
    assert!(session.read(17, Duration::ZERO, None).is_err());
    Ok(())
}

#[test]
fn detach_wakes_a_waiting_reader() -> anyhow::Result<()> {
    let manager = Manager::default();
    let session = manager.spawn(shell("sleep 30"))?;
    let reader = Arc::clone(&session);
    let waiting = std::thread::spawn(move || reader.read(0, DEADLINE, Some(0)));
    // Repeated because the reader may not be waiting yet.
    while !waiting.is_finished() {
        session.detach();
        std::thread::sleep(Duration::from_millis(20));
    }
    let chunk = waiting.join().ok().context("the reader panicked")??;
    assert!(chunk.epoch > 0);
    assert!(session.info().exit.is_none());
    Ok(())
}

#[test]
fn terminate_ends_background_jobs() -> anyhow::Result<()> {
    let manager = Manager::default();
    let session = manager.spawn(shell("set -m; sleep 60 & echo job:$!:; wait"))?;
    let output = output_containing(&session, ":\r\n")?;
    let job = output
        .split("job:")
        .nth(1)
        .and_then(|rest| rest.split(':').next())
        .context("no job ID")?;
    assert!(running(job));
    session.terminate()?;
    assert!(!running(job));
    assert!(session.info().exit.is_some());
    // Terminating again is harmless.
    session.terminate()?;
    Ok(())
}

#[test]
fn terminate_kills_processes_that_ignore_hangup() -> anyhow::Result<()> {
    let manager = Manager::default();
    let session = manager.spawn(shell("trap '' HUP; echo ready; exec sleep 60"))?;
    output_containing(&session, "ready")?;
    session.terminate()?;
    assert_eq!(exit_of(&session)?.signal, Some(9));
    Ok(())
}

#[test]
fn rejects_invalid_requests_and_enforces_the_limit() -> anyhow::Result<()> {
    let manager = Manager::new(Limits {
        max_sessions: 1,
        ..Limits::default()
    });
    let mut spec = shell("true");
    spec.cwd = PathBuf::from("/does/not/exist");
    assert!(manager.spawn(spec).is_err());
    let mut spec = shell("true");
    spec.command = vec!["/does/not/exist".into()];
    assert!(manager.spawn(spec).is_err());
    let session = manager.spawn(shell("true"))?;
    assert!(manager.spawn(shell("true")).is_err());
    manager.remove(session.id())?;
    assert!(manager.session(session.id()).is_err());
    manager.spawn(shell("true"))?;
    manager.shutdown();
    assert!(manager.spawn(shell("true")).is_err());
    Ok(())
}
