use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};

use crate::process::GIT_VARIABLES;

/// Git in one directory, with file monitoring and autostash disabled.
pub(crate) struct Git {
    dir: PathBuf,
}

impl Git {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        command
            .current_dir(&self.dir)
            .args(["-c", "core.fsmonitor=false", "-c", "merge.autostash=false"])
            .args(args)
            .env("GIT_LITERAL_PATHSPECS", "1")
            .env("GIT_TERMINAL_PROMPT", "0");
        for name in GIT_VARIABLES {
            command.env_remove(name);
        }
        command
    }

    /// Pipe the serialized plan into a private child. Concurrent approvals
    /// cannot share a temporary pathname even on coarse clocks.
    pub fn hash_plan(&self, content: &[u8]) -> Result<String> {
        let mut child = self
            .command(&["hash-object", "--stdin", "--no-filters"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let written = child
            .stdin
            .take()
            .context("missing git stdin")?
            .write_all(content);
        let output = child.wait_with_output()?;
        written?;
        ensure!(output.status.success(), "could not hash plan");
        Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
    }

    /// Returns untrimmed standard output.
    pub fn output(&self, args: &[&str]) -> Result<String> {
        let mut command = self.command(args);
        let output = command.output().context("could not start git")?;
        let verb = args.first().copied().unwrap_or_default();
        ensure!(
            output.status.success(),
            "git {verb} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        String::from_utf8(output.stdout).context("git output is not UTF-8")
    }

    pub fn line(&self, args: &[&str]) -> Result<String> {
        Ok(self.output(args)?.trim_end_matches('\n').to_owned())
    }

    pub fn revision(&self, name: &str) -> Result<String> {
        self.line(&["rev-parse", "--verify", &format!("{name}^{{commit}}")])
    }

    pub fn is_clean(&self) -> Result<bool> {
        Ok(self
            .output(&["status", "--porcelain", "--untracked-files=normal"])?
            .is_empty())
    }

    /// Every changed, untracked or ignored path in the worktree.
    pub fn dirty_paths(&self) -> Result<Vec<String>> {
        let status = self.output(&[
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignored=traditional",
        ])?;
        status
            .split_terminator('\0')
            .map(|entry| {
                entry
                    .get(3..)
                    .map(str::to_owned)
                    .context("unexpected git status entry")
            })
            .collect()
    }

    pub fn changed(&self, from: &str, to: &str) -> Result<Vec<String>> {
        let names = self.output(&["diff", "--name-only", "-z", "--no-renames", from, to])?;
        Ok(names.split_terminator('\0').map(str::to_owned).collect())
    }

    /// Rejects staged symlinks and submodules, which can reach outside ownership.
    pub fn reject_staged_links(&self) -> Result<()> {
        let raw = self.output(&["diff", "--cached", "--raw", "-z", "--no-renames"])?;
        for header in raw.split_terminator('\0').filter(|s| s.starts_with(':')) {
            let mode = header.split(' ').nth(1);
            if matches!(mode, Some("120000" | "160000")) {
                bail!("symlinks and submodules cannot be committed by a task");
            }
        }
        Ok(())
    }

    pub fn ensure_signoff(&self, revision: &str) -> Result<()> {
        let trailers = self.output(&[
            "log",
            "-1",
            "--format=%(trailers:key=Signed-off-by,valueonly)",
            revision,
        ])?;
        ensure!(
            !trailers.trim().is_empty(),
            "commit {revision} lacks a DCO sign-off"
        );
        Ok(())
    }

    pub fn add_worktree(&self, path: &Path, branch: Option<&str>, revision: &str) -> Result<()> {
        let path = utf8(path)?;
        match branch {
            Some(branch) => self.output(&["worktree", "add", "-b", branch, path, revision])?,
            None => self.output(&["worktree", "add", "--detach", path, revision])?,
        };
        Ok(())
    }

    pub fn remove_worktree(&self, path: &Path) -> Result<()> {
        self.output(&["worktree", "remove", utf8(path)?])?;
        Ok(())
    }

    /// The worktree that has `reference` checked out.
    pub fn checkout_of(&self, reference: &str) -> Result<Option<PathBuf>> {
        let list = self.output(&["worktree", "list", "--porcelain", "-z"])?;
        let mut path = None;
        for field in list.split('\0') {
            if let Some(value) = field.strip_prefix("worktree ") {
                path = Some(PathBuf::from(value));
            } else if field.strip_prefix("branch ") == Some(reference) {
                return Ok(path);
            }
        }
        Ok(None)
    }

    /// Moves `branch` from `base` to its descendant `head`, or changes nothing.
    pub fn fast_forward(&self, branch: &str, base: &str, head: &str) -> Result<()> {
        let reference = format!("refs/heads/{branch}");
        let current = self.revision(&reference)?;
        if current == head {
            return Ok(());
        }
        ensure!(current == base, "target {branch} changed since approval");
        self.output(&["merge-base", "--is-ancestor", base, head])?;
        match self.checkout_of(&reference)? {
            Some(path) => {
                let checkout = Git::new(path);
                ensure!(
                    checkout.is_clean()?,
                    "target {branch} has uncommitted changes"
                );
                ensure!(
                    checkout.line(&["symbolic-ref", "HEAD"])? == reference
                        && checkout.revision("HEAD")? == base,
                    "target checkout changed"
                );
                checkout.output(&[
                    "merge",
                    "--ff-only",
                    "--no-overwrite-ignore",
                    "--no-stat",
                    head,
                ])?;
            }
            None => {
                self.output(&["update-ref", &reference, head, base])?;
            }
        }
        ensure!(
            self.revision(&reference)? == head,
            "target {branch} was not advanced to the checked revision"
        );
        Ok(())
    }
}

pub(crate) fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .with_context(|| format!("path is not UTF-8: {}", path.display()))
}
