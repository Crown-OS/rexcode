use std::path::{Path, PathBuf};

use crate::{Error, Repository, Result, check_path, process};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    /// HEAD to index.
    Staged,
    /// Index to working tree.
    Unstaged,
    /// Untracked files shown as additions.
    Untracked,
}

const FORMAT: [&str; 5] = [
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

impl Repository {
    /// Compare a listed branch tip to tracked files under a project directory.
    /// Pin the commit so a branch move cannot change a preview in flight.
    pub fn compare_project(&self, commit: &str, directory: &Path, limit: usize) -> Result<Vec<u8>> {
        check_path(directory)?;
        if !matches!(commit.len(), 40 | 64) || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::UnknownCommit(commit.to_owned()));
        }
        let mut command = self.command();
        command
            .env("GIT_OPTIONAL_LOCKS", "0")
            .args(["--literal-pathspecs", "diff"])
            .args(FORMAT)
            .args(["--no-renames", commit, "--"])
            .arg(directory);
        read_patch(&mut command, false, Some(limit))
    }

    /// Returns a patch, limited to `paths` unless it is empty.
    pub fn diff(&self, kind: DiffKind, paths: &[PathBuf]) -> Result<Vec<u8>> {
        self.diff_inner(kind, paths, None)
    }

    /// Return at most the first `limit` bytes without buffering the full patch.
    pub fn diff_prefix(&self, kind: DiffKind, paths: &[PathBuf], limit: usize) -> Result<Vec<u8>> {
        self.diff_inner(kind, paths, Some(limit))
    }

    fn diff_inner(
        &self,
        kind: DiffKind,
        paths: &[PathBuf],
        limit: Option<usize>,
    ) -> Result<Vec<u8>> {
        for path in paths {
            check_path(path)?;
        }
        if kind == DiffKind::Untracked {
            return self.untracked_diff(paths, limit);
        }
        let mut command = self.command();
        command
            .env("GIT_OPTIONAL_LOCKS", "0")
            .args(["--literal-pathspecs", "diff"])
            .args(FORMAT);
        if kind == DiffKind::Staged {
            command.arg("--cached");
        }
        command.arg("--").args(paths);
        read_patch(&mut command, false, limit)
    }

    fn untracked_diff(&self, paths: &[PathBuf], limit: Option<usize>) -> Result<Vec<u8>> {
        let status = self.entries()?;
        let untracked: Vec<&Path> = status
            .iter()
            .filter(|entry| entry.kind == crate::EntryKind::Untracked)
            .map(|entry| entry.path.as_path())
            .collect();
        // `--no-index` reads any file, so only listed files may reach it.
        if let Some(path) = paths
            .iter()
            .find(|path| !untracked.contains(&path.as_path()))
        {
            return Err(Error::NotUntracked(path.clone()));
        }
        let selected = if paths.is_empty() {
            untracked
        } else {
            paths.iter().map(PathBuf::as_path).collect()
        };

        let mut patch = Vec::new();
        for path in selected {
            // Nested repositories are listed as directories.
            if path.as_os_str().as_encoded_bytes().ends_with(b"/") {
                continue;
            }
            // A bare `-` would mean standard input.
            let argument = if path == Path::new("-") {
                Path::new("./-")
            } else {
                path
            };
            let mut command = self.command();
            command
                .args(["diff", "--no-index"])
                .args(FORMAT)
                .args(["--", "/dev/null"])
                .arg(argument);
            let left = limit.map(|n| n.saturating_sub(patch.len()));
            if left == Some(0) {
                break;
            }
            patch.extend(read_patch(&mut command, true, left)?);
        }
        Ok(patch)
    }
}

fn read_patch(
    command: &mut std::process::Command,
    no_index: bool,
    limit: Option<usize>,
) -> Result<Vec<u8>> {
    use std::io::Read;
    use std::process::Stdio;
    let output = if let Some(limit) = limit {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = Vec::new();
        let read = child
            .stdout
            .take()
            .expect("requested piped stdout")
            .take(limit as u64)
            .read_to_end(&mut stdout);
        if read.is_err() || stdout.len() == limit {
            let _ = child.kill();
        }
        let status = child.wait()?;
        read?;
        if stdout.len() == limit {
            return Ok(stdout);
        }
        process::Output {
            code: status.code(),
            stdout,
            stderr: Vec::new(),
        }
    } else {
        process::run("git diff", command)?
    };
    if output.code == Some(0) || (no_index && output.code == Some(1) && !output.stdout.is_empty()) {
        Ok(output.stdout)
    } else {
        Err(output.into_error("git diff"))
    }
}
