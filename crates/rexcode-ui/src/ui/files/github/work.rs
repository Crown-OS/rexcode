//! An issue fix starts on a new branch in a sibling checkout. Keep the user's
//! edited files, chat draft and terminal session out of this operation.

use std::fs::{self, DirBuilder};
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use crownui::prelude::Cx;
use rexcode_git::{Repository, WorktreeBranch};
use rexcode_terminal::{MAX_INPUT_BYTES, SpawnSpec};

use super::App;
use crate::model::Screen;
use crate::ui::shortcuts::place::{Head, repository};

fn destination(root: &Path, number: u64) -> Result<PathBuf, String> {
    let name = root
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Invalid project folder.")?;
    if number == 0 {
        return Err("Invalid GitHub issue number.".into());
    }
    Ok(root.with_file_name(format!("{name}-rexcode-issue-{number}")))
}

/// Called on the background worker. Git accepts an existing empty directory,
/// so reserve it exclusively before attempting the checkout.
pub(super) fn create(root: &Path, number: u64) -> Result<PathBuf, String> {
    let path = destination(root, number)?;
    let repo = Repository::open(root).map_err(|e| e.to_string())?;
    if !root.is_absolute()
        || repo.root() != root
        || !root.canonicalize().is_ok_and(|path| path == root)
    {
        return Err("Open the Git repository root to start an issue fix.".into());
    }
    DirBuilder::new()
        .mode(0o700)
        .create(&path)
        .map_err(|e| format!("Cannot create {}. {e}", path.display()))?;
    let branch = WorktreeBranch::New {
        name: format!("rexcode/issue-{number}"),
        start: "HEAD".into(),
    };
    if let Err(error) = repo.create_worktree(&path, &branch) {
        // Leave any checkout files intact, even after a failed Git hook.
        let _ = fs::remove_dir(&path);
        return Err(format!("Cannot prepare {}. {error}", path.display()));
    }
    Ok(path)
}

// Resolve Git's administrative paths without spawning Git from the UI.
// A linked worktree or submodule can itself be the original project.
fn pointer(path: &Path) -> Option<String> {
    let info = path.symlink_metadata().ok()?;
    if !info.is_file() || info.len() > 4096 {
        return None;
    }
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(4097)
        .read_to_string(&mut text)
        .ok()?;
    text.truncate(text.trim_end_matches(['\r', '\n']).len());
    Some(text)
}

fn common(root: &Path) -> Option<PathBuf> {
    let dot = root.join(".git");
    let dir = if dot.symlink_metadata().ok()?.is_dir() {
        dot
    } else {
        root.join(pointer(&dot)?.strip_prefix("gitdir: ")?)
    };
    let link = dir.join("commondir");
    if link.try_exists().ok()? {
        dir.join(pointer(&link)?).canonicalize().ok()
    } else {
        dir.canonicalize().ok()
    }
}

fn command(root: &Path, worktree: &Path, prompt: &str) -> Result<SpawnSpec, String> {
    if prompt.trim().is_empty() || prompt.contains('\0') || prompt.len() > MAX_INPUT_BYTES {
        return Err("Enter a nonempty fix prompt of at most 64 KiB without NUL characters.".into());
    }
    let invalid = "The issue worktree changed. Check its project and branch.";
    if !root.is_absolute()
        || root.parent() != worktree.parent()
        || !worktree.canonicalize().is_ok_and(|path| path == worktree)
        || !worktree.join(".git").is_file()
    {
        return Err(invalid.into());
    }
    let (Head::Branch(branch), true) = repository(worktree) else {
        return Err(invalid.into());
    };
    let number = branch
        .strip_prefix("rexcode/issue-")
        .and_then(|s| s.parse().ok())
        .ok_or(invalid)?;
    if destination(root, number)? != worktree
        || common(worktree).ok_or(invalid)? != common(root).ok_or(invalid)?
    {
        return Err(invalid.into());
    }
    Ok(SpawnSpec {
        command: vec!["claude".into(), "--".into(), prompt.into()],
        cwd: worktree.to_owned(),
        env: Vec::new(),
        size: Default::default(),
    })
}

pub(super) fn launch(
    cx: &mut Cx,
    app: &App,
    root: &Path,
    worktree: &Path,
    prompt: &str,
) -> Result<(), String> {
    if app
        .controller
        .borrow()
        .as_ref()
        .is_none_or(|c| c.files().root() != root)
    {
        return Err("Return to the issue's project before starting Claude.".into());
    }
    {
        let mut terminal = app.terminal.borrow_mut();
        if terminal.active() || terminal.busy() {
            return Err("Detach the current terminal or wait until it is idle.".into());
        }
        terminal.start(command(root, worktree, prompt)?);
        if !terminal.active() {
            return Err(terminal.status().into());
        }
    }
    app.act(cx, |controller| controller.show(Screen::Terminal));
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::process::Command;

    use super::*;

    fn project(parent: &Path, name: &str) -> anyhow::Result<PathBuf> {
        let root = parent.join(name);
        fs::create_dir(&root)?;
        fs::write(root.join("file"), "committed")?;
        for args in [
            &["init", "-q"][..],
            &["add", "file"],
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.org",
                "commit",
                "-qm",
                "first",
            ],
        ] {
            anyhow::ensure!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .status()?
                    .success()
            );
        }
        Ok(root.canonicalize()?)
    }

    #[test]
    fn fixes_use_committed_files_and_a_single_literal_argument() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = project(tmp.path(), "My project")?;
        fs::write(root.join("file"), "local draft")?;
        let tree = create(&root, 42).map_err(anyhow::Error::msg)?;
        assert_eq!(fs::read_to_string(tree.join("file"))?, "committed");
        assert_eq!(fs::read_to_string(root.join("file"))?, "local draft");
        let text = "--help; $(echo hi)\nsecond line";
        let spec = command(&root, &tree, text).map_err(anyhow::Error::msg)?;
        assert_eq!(spec.command, ["claude", "--", text]);
        assert_eq!(spec.cwd, tree);
        assert!(command(&root, &tree, " ").is_err());
        assert!(command(&root, &tree, "a\0b").is_err());
        assert!(command(&root, &tree, &"x".repeat(MAX_INPUT_BYTES + 1)).is_err());
        assert!(create(&root, 42).is_err());
        Ok(())
    }

    #[test]
    fn collisions_and_unrelated_repositories_are_refused() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = project(tmp.path(), "first")?;
        let other = project(tmp.path(), "second")?;
        let path = root.with_file_name("first-rexcode-issue-7");
        symlink(&other, &path)?;
        assert!(create(&root, 7).is_err());
        assert!(path.is_symlink());
        assert!(create(&root, 0).is_err());
        fs::create_dir(root.join("subfolder"))?;
        assert!(create(&root.join("subfolder"), 1).is_err());
        let path = root.with_file_name("first-rexcode-issue-8");
        fs::create_dir(&path)?;
        assert!(create(&root, 8).is_err());
        assert!(path.is_dir());
        let path = root.with_file_name("first-rexcode-issue-9");
        Repository::open(&other)?.create_worktree(
            &path,
            &WorktreeBranch::New {
                name: "rexcode/issue-9".into(),
                start: "HEAD".into(),
            },
        )?;
        assert!(command(&root, &path, "fix it").is_err());
        Ok(())
    }
}
