#![allow(dead_code)]

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rexcode_git::Repository;
use tempfile::TempDir;

pub type TestResult = Result<(), Box<dyn Error>>;

/// A repository in a temporary directory, isolated from the user's settings.
pub struct Fixture {
    pub directory: TempDir,
    pub root: PathBuf,
    pub repository: Repository,
}

impl Fixture {
    /// A repository without commits.
    pub fn empty() -> Result<Self, Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("repository");
        fs::create_dir(&root)?;
        git(&root, &["init", "--quiet", "--initial-branch=main"])?;
        for (key, value) in [
            ("user.name", "Test Writer"),
            ("user.email", "writer@example.com"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
            ("core.excludesFile", "/dev/null"),
            ("core.hooksPath", ".git/hooks"),
        ] {
            git(&root, &["config", key, value])?;
        }
        let repository = Repository::open(&root)?;
        Ok(Self {
            directory,
            root,
            repository,
        })
    }

    /// A repository with `tracked.txt` committed.
    pub fn committed() -> Result<Self, Box<dyn Error>> {
        let fixture = Self::empty()?;
        fixture.write("tracked.txt", "one\n")?;
        git(&fixture.root, &["add", "tracked.txt"])?;
        git(&fixture.root, &["commit", "--quiet", "-m", "initial"])?;
        Ok(fixture)
    }

    pub fn write(&self, path: &str, contents: &str) -> std::io::Result<()> {
        fs::write(self.root.join(path), contents)
    }

    pub fn hook(&self, name: &str, script: &str) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let hooks = self.root.join(".git/hooks");
        fs::create_dir_all(&hooks)?;
        let path = hooks.join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}\n"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
    }
}

pub fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

pub fn git(directory: &Path, arguments: &[&str]) -> Result<String, Box<dyn Error>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(arguments)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok(String::from_utf8(output.stdout)?.trim_end().to_string())
}
