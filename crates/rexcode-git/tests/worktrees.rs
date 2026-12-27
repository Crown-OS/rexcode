mod support;

use std::path::Path;
use std::process::Command;

use rexcode_git::{Error, WorktreeBranch};
use support::{Fixture, TestResult, paths};

#[test]
fn creates_and_lists_branches_and_worktrees() -> TestResult {
    let fixture = Fixture::committed()?;
    let repository = &fixture.repository;
    repository.create_branch("topic", "HEAD")?;
    let names: Vec<_> = repository
        .branches()?
        .into_iter()
        .map(|branch| (branch.reference, branch.current))
        .collect();
    assert_eq!(
        names,
        [
            ("refs/heads/main".to_string(), true),
            ("refs/heads/topic".to_string(), false),
        ]
    );

    let existing = fixture.directory.path().join("existing tree");
    repository.create_worktree(&existing, &WorktreeBranch::Existing("topic".into()))?;
    let fresh = fixture.directory.path().join("fresh");
    let linked = repository.create_worktree(
        &fresh,
        &WorktreeBranch::New {
            name: "feature".into(),
            start: "main".into(),
        },
    )?;
    let branches: Vec<_> = repository
        .worktrees()?
        .into_iter()
        .map(|worktree| worktree.branch)
        .collect();
    assert_eq!(branches.len(), 3);
    assert!(branches.contains(&Some("refs/heads/feature".into())));

    // Commits in a linked worktree move only its branch.
    std::fs::write(fresh.join("linked.txt"), "linked\n")?;
    let revision = linked.stage(&paths(&["linked.txt"]), None)?;
    linked.commit("linked", &revision)?;
    assert_ne!(linked.revision()?.head, repository.revision()?.head);
    Ok(())
}

#[test]
fn rejects_bad_worktree_requests() -> TestResult {
    let fixture = Fixture::committed()?;
    let repository = &fixture.repository;
    let path = fixture.directory.path().join("tree");
    for name in ["-b", "a b", "@{-1}", ""] {
        assert!(matches!(
            repository.create_branch(name, "HEAD"),
            Err(Error::InvalidBranch(_))
        ));
    }
    assert!(matches!(
        repository.create_branch("topic", "--all"),
        Err(Error::UnknownCommit(_))
    ));
    assert!(matches!(
        repository.create_worktree(&path, &WorktreeBranch::Existing("missing".into())),
        Err(Error::UnknownCommit(_))
    ));
    assert!(matches!(
        repository.create_worktree(&path, &WorktreeBranch::Existing("main".into())),
        Err(Error::Failed { .. })
    ));
    assert!(matches!(
        repository.create_worktree(Path::new("tree"), &WorktreeBranch::Existing("main".into())),
        Err(Error::RelativeWorktree(_))
    ));
    assert!(!path.exists());
    Ok(())
}

#[test]
fn binary_commits_the_reviewed_revision() -> TestResult {
    let fixture = Fixture::committed()?;
    fixture.write("tracked.txt", "two\n")?;
    let run = |arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_rexcode-git"))
            .arg("-C")
            .arg(&fixture.root)
            .args(arguments)
            .output()
    };

    let staged = run(&["stage", "tracked.txt"])?;
    assert!(staged.status.success());
    let token: String = serde_json::from_slice(&staged.stdout)?;
    let committed = run(&["commit", "--expect", &token, "-m", "two"])?;
    assert!(committed.status.success());
    let repeated = run(&["commit", "--expect", &token, "-m", "two"])?;
    assert!(!repeated.status.success());
    assert!(String::from_utf8(repeated.stderr)?.contains("repository changed"));
    Ok(())
}
