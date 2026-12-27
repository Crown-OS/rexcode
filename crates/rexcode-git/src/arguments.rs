//! Command line parsing for the `rexcode-git` binary.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, bail, ensure};
use rexcode_git::{DiffKind, Revision, WorktreeBranch};

pub const USAGE: &str = "usage: rexcode-git [-C DIR] COMMAND
  status
  diff staged|unstaged|untracked [PATH...]
  stage [--expect REVISION] PATH...
  unstage [--expect REVISION] PATH...
  commit --expect REVISION -m MESSAGE
  branches
  branch-create NAME [START]
  worktrees
  worktree-add PATH --branch NAME
  worktree-add PATH --new-branch NAME [--from START]
  issues [--limit N]
  issue NUMBER
  prs [--limit N]
  pr NUMBER
  checks NUMBER

File paths are relative to the top of the working tree.
REVISION comes from status, stage or unstage. Use -- before paths starting with -.";

const DEFAULT_LIMIT: u32 = 30;

#[derive(Debug, PartialEq, Eq)]
pub struct Invocation {
    pub directory: PathBuf,
    pub action: Action,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Status,
    Diff {
        kind: DiffKind,
        paths: Vec<PathBuf>,
    },
    Stage {
        paths: Vec<PathBuf>,
        expected: Option<Revision>,
    },
    Unstage {
        paths: Vec<PathBuf>,
        expected: Option<Revision>,
    },
    Commit {
        message: String,
        expected: Revision,
    },
    Branches,
    CreateBranch {
        name: String,
        start: String,
    },
    Worktrees,
    CreateWorktree {
        path: PathBuf,
        branch: WorktreeBranch,
    },
    Issues {
        limit: u32,
    },
    Issue {
        number: u64,
    },
    PullRequests {
        limit: u32,
    },
    PullRequest {
        number: u64,
    },
    Checks {
        number: u64,
    },
}

/// Parses the arguments that follow the program name.
pub fn parse(arguments: impl IntoIterator<Item = String>) -> anyhow::Result<Invocation> {
    let mut arguments = arguments.into_iter();
    let mut verb = arguments.next().context(USAGE)?;
    let mut directory = PathBuf::from(".");
    if verb == "-C" {
        directory = arguments.next().context("-C needs a directory")?.into();
        verb = arguments.next().context(USAGE)?;
    }

    let mut options = BTreeMap::new();
    let mut positionals = Vec::new();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--" => positionals.extend(arguments.by_ref()),
            "--expect" | "-m" | "--limit" | "--branch" | "--new-branch" | "--from" => {
                let value = arguments
                    .next()
                    .with_context(|| format!("{argument} needs a value"))?;
                ensure!(
                    options.insert(argument.clone(), value).is_none(),
                    "{argument} given twice"
                );
            }
            option if option.starts_with('-') => bail!("unknown option {option}\n{USAGE}"),
            _ => positionals.push(argument),
        }
    }

    let action = action(&verb, &mut options, positionals)?;
    if let Some(option) = options.keys().next() {
        bail!("{verb} does not take {option}");
    }
    Ok(Invocation { directory, action })
}

/// Builds the action, removing each option that it accepts.
fn action(
    verb: &str,
    options: &mut BTreeMap<String, String>,
    positionals: Vec<String>,
) -> anyhow::Result<Action> {
    let paths = |words: &[String]| words.iter().map(PathBuf::from).collect::<Vec<_>>();
    Ok(match (verb, positionals.as_slice()) {
        ("status", []) => Action::Status,
        ("diff", [kind, rest @ ..]) => Action::Diff {
            kind: match kind.as_str() {
                "staged" => DiffKind::Staged,
                "unstaged" => DiffKind::Unstaged,
                "untracked" => DiffKind::Untracked,
                _ => bail!(USAGE),
            },
            paths: paths(rest),
        },
        ("stage", [_, ..]) => Action::Stage {
            paths: paths(&positionals),
            expected: revision(options)?,
        },
        ("unstage", [_, ..]) => Action::Unstage {
            paths: paths(&positionals),
            expected: revision(options)?,
        },
        ("commit", []) => Action::Commit {
            message: options.remove("-m").context("commit needs -m")?,
            expected: revision(options)?.context("commit needs --expect")?,
        },
        ("branches", []) => Action::Branches,
        ("branch-create", [name]) => Action::CreateBranch {
            name: name.clone(),
            start: "HEAD".into(),
        },
        ("branch-create", [name, start]) => Action::CreateBranch {
            name: name.clone(),
            start: start.clone(),
        },
        ("worktrees", []) => Action::Worktrees,
        ("worktree-add", [path]) => {
            let existing = options.remove("--branch");
            let new = options.remove("--new-branch");
            let branch = match (existing, new) {
                (Some(name), None) => WorktreeBranch::Existing(name),
                (None, Some(name)) => WorktreeBranch::New {
                    name,
                    start: options.remove("--from").unwrap_or_else(|| "HEAD".into()),
                },
                _ => bail!("worktree-add needs one of --branch or --new-branch"),
            };
            Action::CreateWorktree {
                path: path.into(),
                branch,
            }
        }
        ("issues", []) => Action::Issues {
            limit: limit(options)?,
        },
        ("issue", [text]) => Action::Issue {
            number: number(text)?,
        },
        ("prs", []) => Action::PullRequests {
            limit: limit(options)?,
        },
        ("pr", [text]) => Action::PullRequest {
            number: number(text)?,
        },
        ("checks", [text]) => Action::Checks {
            number: number(text)?,
        },
        _ => bail!(USAGE),
    })
}

fn revision(options: &mut BTreeMap<String, String>) -> anyhow::Result<Option<Revision>> {
    Ok(options
        .remove("--expect")
        .map(|token| token.parse::<Revision>())
        .transpose()?)
}

fn limit(options: &mut BTreeMap<String, String>) -> anyhow::Result<u32> {
    let limit = match options.remove("--limit") {
        Some(text) => text.parse().context("invalid limit")?,
        None => DEFAULT_LIMIT,
    };
    ensure!(limit > 0, "limit must be positive");
    Ok(limit)
}

fn number(text: &str) -> anyhow::Result<u64> {
    text.parse().context("invalid number")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_words(words: &[&str]) -> anyhow::Result<Invocation> {
        parse(words.iter().map(|word| word.to_string()))
    }

    #[test]
    fn parses_commit_and_dashed_paths() -> anyhow::Result<()> {
        let token = "unborn:abc123:refs/heads/main";
        assert_eq!(
            parse_words(&["-C", "/repo", "commit", "--expect", token, "-m", "-x"])?,
            Invocation {
                directory: "/repo".into(),
                action: Action::Commit {
                    message: "-x".into(),
                    expected: token.parse()?,
                },
            }
        );
        assert_eq!(
            parse_words(&["stage", "--", "-file"])?.action,
            Action::Stage {
                paths: vec!["-file".into()],
                expected: None,
            }
        );
        Ok(())
    }

    #[test]
    fn rejects_bad_input() {
        for words in [
            vec![],
            vec!["push"],
            vec!["stage"],
            vec!["commit", "-m", "x"],
            vec!["commit", "--expect", "bad", "-m", "x"],
            vec!["status", "--limit", "1"],
            vec!["issues", "--limit", "0"],
            vec!["pr", "-1"],
            vec!["worktree-add", "/tmp/x"],
            vec!["worktree-add", "/tmp/x", "--branch", "a", "--from", "b"],
        ] {
            assert!(parse_words(&words).is_err(), "accepted {words:?}");
        }
    }
}
