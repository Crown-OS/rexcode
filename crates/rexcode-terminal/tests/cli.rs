//! The binary as server and client over a private socket.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Output};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};

const DEADLINE: Duration = Duration::from_secs(10);

/// Stops the server if a test fails part way.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn command(runtime: &Path, arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rexcode-terminal"));
    command.env("XDG_RUNTIME_DIR", runtime).args(arguments);
    command
}

fn run(runtime: &Path, arguments: &[&str]) -> anyhow::Result<Output> {
    Ok(command(runtime, arguments).output()?)
}

fn succeed(runtime: &Path, arguments: &[&str]) -> anyhow::Result<String> {
    let output = run(runtime, arguments)?;
    ensure!(
        output.status.success(),
        "{arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn eventually(mut done: impl FnMut() -> anyhow::Result<bool>) -> anyhow::Result<()> {
    let deadline = Instant::now() + DEADLINE;
    while !done()? {
        ensure!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

#[test]
fn sessions_survive_between_client_processes() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let runtime = root.path();
    let mut server = Running(command(runtime, &["serve"]).spawn()?);
    eventually(|| Ok(run(runtime, &["list"])?.status.success()))?;

    let directory = runtime.join("rexcode");
    let mode = |path: &Path| -> anyhow::Result<u32> {
        Ok(std::fs::symlink_metadata(path)?.permissions().mode() & 0o777)
    };
    assert_eq!(mode(&directory)?, 0o700);
    assert_eq!(mode(&directory.join("terminal.sock"))?, 0o600);
    assert!(!run(runtime, &["serve"])?.status.success());

    let spawned = succeed(
        runtime,
        &[
            "spawn",
            "--",
            "/bin/sh",
            "-c",
            "stty -echo; echo ready; read line; echo got:$line; exec sleep 60",
        ],
    )?;
    let id = spawned.trim();
    let shows = |needle: &str| -> anyhow::Result<bool> {
        Ok(succeed(runtime, &["screen", id])?.contains(needle))
    };
    eventually(|| shows("ready"))?;
    succeed(runtime, &["resize", id, "30", "90"])?;
    succeed(runtime, &["input", id, "--enter", "again"])?;
    eventually(|| shows("got:again"))?;
    assert!(succeed(runtime, &["output", id])?.contains("got:again"));
    succeed(runtime, &["detach", id])?;
    assert!(succeed(runtime, &["list"])?.contains("running\t30x90"));
    assert!(!run(runtime, &["attach", id])?.status.success());

    succeed(runtime, &["kill", id])?;
    assert!(succeed(runtime, &["list"])?.contains("signal "));
    assert!(succeed(runtime, &["output", id])?.contains("got:again"));
    succeed(runtime, &["remove", id])?;
    assert!(!run(runtime, &["screen", id])?.status.success());

    succeed(runtime, &["shutdown"])?;
    eventually(|| Ok(server.0.try_wait().context("cannot wait")?.is_some()))?;
    assert!(!directory.join("terminal.sock").exists());
    Ok(())
}

#[test]
fn refuses_a_shared_runtime_directory() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let directory = root.path().join("rexcode");
    std::fs::create_dir(&directory)?;
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o755))?;
    let output = run(root.path(), &["serve"])?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("private"));
    Ok(())
}
