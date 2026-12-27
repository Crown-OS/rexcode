//! Staging and unstaging.

use std::path::PathBuf;

use crate::{Error, Repository, Result, Revision, check_path};

impl Repository {
    /// Stages additions, changes and deletions under `paths`.
    ///
    /// `expected` is checked before staging; the check and the update are not
    /// atomic.
    pub fn stage(&self, paths: &[PathBuf], expected: Option<&Revision>) -> Result<Revision> {
        self.update_index(&["add", "--all"], paths, expected)
    }

    /// Restores `paths` in the index from HEAD without touching files.
    ///
    /// To undo a staged rename, name both the old and the new path.
    pub fn unstage(&self, paths: &[PathBuf], expected: Option<&Revision>) -> Result<Revision> {
        self.update_index(&["reset", "--quiet"], paths, expected)
    }

    fn update_index(
        &self,
        action: &[&str],
        paths: &[PathBuf],
        expected: Option<&Revision>,
    ) -> Result<Revision> {
        // With no paths, `reset` would unstage everything.
        if paths.is_empty() {
            return Err(Error::NoPaths);
        }
        for path in paths {
            check_path(path)?;
        }
        if let Some(expected) = expected {
            self.expect_revision(expected)?;
        }
        let mut command = self.command();
        command
            .arg("--literal-pathspecs")
            .args(action)
            .arg("--")
            .args(paths);
        crate::process::success("git", &mut command)?;
        self.revision()
    }
}
