//! Shows a project's folder in the desktop's file manager.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use crownui::prelude::*;

use crate::ui::set;

const OPENER: &str = "xdg-open";
const POLL: Duration = Duration::from_millis(100);
/// An opener still running after this many polls is taken to be waiting for the
/// file manager it started.
const MAX_POLLS: u32 = 300;

type Outcome = Result<(), String>;

/// Runs `opener` on the local folder `root` on its own thread, which also reaps
/// it. Anything but a folder is refused, as `opener` would launch its handler.
fn launch(opener: impl Into<OsString>, root: &Path) -> Result<Receiver<Outcome>, String> {
    if !root.is_absolute() || !root.is_dir() {
        return Err(format!("there is no folder at {}", root.display()));
    }
    let mut command = Command::new(opener.into());
    command
        .arg(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("show-folder".to_owned())
        .spawn(move || {
            let program = command.get_program().to_string_lossy().into_owned();
            let outcome = match command.status() {
                Ok(status) if status.success() => Ok(()),
                Ok(status) => Err(format!("{program} failed ({status})")),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    Err(format!("{program} is not installed"))
                }
                Err(error) => Err(format!("cannot run {program}: {error}")),
            };
            // Nobody listens once the view is gone.
            let _ = sender.send(outcome);
        })
        .map_err(|error| format!("cannot start the file manager: {error}"))?;
    Ok(receiver)
}

fn failure(reason: &str) -> String {
    format!("Could not show the folder: {reason}.")
}

fn wait(cx: &mut Cx, outcome: Receiver<Outcome>, message: Signal<String>, polls: u32) {
    cx.spawn(
        async { tokio::time::sleep(POLL).await },
        move |cx, ()| match outcome.try_recv() {
            Ok(Ok(())) => {}
            Ok(Err(reason)) => set(cx, message, failure(&reason)),
            Err(TryRecvError::Empty) if polls < MAX_POLLS => wait(cx, outcome, message, polls + 1),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                set(cx, message, failure("the opener stopped unexpectedly"));
            }
        },
    );
}

/// Shows `root`, and reports a failure in `message`.
pub(super) fn reveal(cx: &mut Cx, root: &Path, message: Signal<String>) {
    set(cx, message, String::new());
    match launch(OPENER, root) {
        Ok(outcome) => wait(cx, outcome, message, 0),
        Err(reason) => set(cx, message, failure(&reason)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_folders_and_reports_failures() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let run = |opener: &str| -> Result<Outcome, Box<dyn std::error::Error>> {
            Ok(launch(opener, folder.path())?.recv_timeout(Duration::from_secs(5))?)
        };
        assert_eq!(run("true")?, Ok(()));
        assert!(run("false")?.is_err_and(|e| e.starts_with("false failed")));
        assert_eq!(
            run("/no/such/opener")?,
            Err("/no/such/opener is not installed".to_owned())
        );
        let file = folder.path().join("file");
        std::fs::write(&file, "")?;
        for refused in [file.as_path(), Path::new("."), Path::new("https://a.test")] {
            assert!(launch("true", refused).is_err(), "{}", refused.display());
        }
        Ok(())
    }
}
