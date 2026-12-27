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
    /// Returns a patch, limited to `paths` unless it is empty.
    pub fn diff(&self, kind: DiffKind, paths: &[PathBuf]) -> Result<Vec<u8>> {
        for path in paths {
            check_path(path)?;
        }
        if kind == DiffKind::Untracked {
            return self.untracked_diff(paths);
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
        process::success("git diff", &mut command)
    }

    fn untracked_diff(&self, paths: &[PathBuf]) -> Result<Vec<u8>> {
        let status = self.status()?;
        let untracked: Vec<&Path> = status
            .untracked()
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
            let output = process::run("git diff", &mut command)?;
            match output.code {
                Some(0) => {}
                Some(1) if !output.stdout.is_empty() => {}
                _ => return Err(output.into_error("git diff")),
            }
            patch.extend(output.stdout);
        }
        Ok(patch)
    }
}
