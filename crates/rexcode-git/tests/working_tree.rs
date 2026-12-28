mod support;

use std::fs;
use std::path::{Path, PathBuf};

use rexcode_git::{Change, DiffKind, Error};
use support::{Fixture, TestResult, git, paths};

fn patch(fixture: &Fixture, kind: DiffKind) -> Result<String, Box<dyn std::error::Error>> {
    Ok(String::from_utf8(fixture.repository.diff(kind, &[])?)?)
}

#[test]
fn separates_staged_unstaged_and_untracked() -> TestResult {
    let fixture = Fixture::committed()?;
    fixture.write("tracked.txt", "two\n")?;
    fixture.repository.stage(&paths(&["tracked.txt"]), None)?;
    fixture.write("tracked.txt", "three\n")?;
    fixture.write("new file.txt", "fresh\n")?;

    let status = fixture.repository.status()?;
    let staged: Vec<_> = status.staged().map(|entry| &entry.path).collect();
    let unstaged: Vec<_> = status.unstaged().map(|entry| &entry.path).collect();
    let untracked: Vec<_> = status.untracked().map(|entry| &entry.path).collect();
    assert_eq!(staged, [Path::new("tracked.txt")]);
    assert_eq!(unstaged, [Path::new("tracked.txt")]);
    assert_eq!(untracked, [Path::new("new file.txt")]);

    assert!(patch(&fixture, DiffKind::Staged)?.contains("-one\n+two\n"));
    assert!(patch(&fixture, DiffKind::Unstaged)?.contains("-two\n+three\n"));
    assert!(patch(&fixture, DiffKind::Untracked)?.contains("+fresh\n"));
    Ok(())
}

#[test]
fn stages_deletions_and_unstages_without_touching_files() -> TestResult {
    let fixture = Fixture::committed()?;
    fs::remove_file(fixture.root.join("tracked.txt"))?;
    fixture.repository.stage(&paths(&["tracked.txt"]), None)?;
    let status = fixture.repository.status()?;
    assert_eq!(status.entries[0].staged, Some(Change::Deleted));

    fixture
        .repository
        .unstage(&paths(&["tracked.txt"]), Some(&status.revision))?;
    let status = fixture.repository.status()?;
    assert_eq!(status.entries[0].staged, None);
    assert_eq!(status.entries[0].unstaged, Some(Change::Deleted));
    Ok(())
}

#[test]
fn unstages_before_the_first_commit() -> TestResult {
    let fixture = Fixture::empty()?;
    fixture.write("first.txt", "first\n")?;
    fixture.repository.stage(&paths(&["first.txt"]), None)?;
    fixture.repository.unstage(&paths(&["first.txt"]), None)?;
    let status = fixture.repository.status()?;
    assert_eq!(status.staged().count(), 0);
    assert_eq!(status.untracked().count(), 1);
    Ok(())
}

#[test]
fn treats_paths_literally() -> TestResult {
    let fixture = Fixture::committed()?;
    fixture.write("*.txt", "star\n")?;
    fixture.write("other.txt", "other\n")?;
    fixture.repository.stage(&paths(&["*.txt"]), None)?;
    let status = fixture.repository.status()?;
    let staged: Vec<_> = status.staged().map(|entry| &entry.path).collect();
    assert_eq!(staged, [Path::new("*.txt")]);
    Ok(())
}

#[test]
fn rejects_stale_and_unsafe_requests() -> TestResult {
    let fixture = Fixture::committed()?;
    let reviewed = fixture.repository.revision()?;
    fixture.write("a.txt", "a\n")?;
    fixture.repository.stage(&paths(&["a.txt"]), None)?;
    assert!(matches!(
        fixture
            .repository
            .stage(&paths(&["a.txt"]), Some(&reviewed)),
        Err(Error::Stale { .. })
    ));
    assert!(matches!(
        fixture.repository.unstage(&[], None),
        Err(Error::NoPaths)
    ));
    for path in ["../outside", "/etc/passwd", ""] {
        let path = [PathBuf::from(path)];
        assert!(matches!(
            fixture.repository.stage(&path, None),
            Err(Error::InvalidPath(_))
        ));
        assert!(matches!(
            fixture.repository.diff(DiffKind::Untracked, &path),
            Err(Error::InvalidPath(_))
        ));
    }
    assert!(matches!(
        fixture
            .repository
            .diff(DiffKind::Untracked, &paths(&["tracked.txt"])),
        Err(Error::NotUntracked(_))
    ));
    Ok(())
}

#[test]
fn reports_conflicts() -> TestResult {
    let fixture = Fixture::committed()?;
    let root = &fixture.root;
    git(root, &["switch", "--quiet", "-c", "side"])?;
    fixture.write("tracked.txt", "side\n")?;
    git(root, &["commit", "--quiet", "-am", "side"])?;
    git(root, &["switch", "--quiet", "main"])?;
    fixture.write("tracked.txt", "main\n")?;
    git(root, &["commit", "--quiet", "-am", "main"])?;
    assert!(git(root, &["merge", "side"]).is_err());

    let status = fixture.repository.status()?;
    assert_eq!(status.revision.index_tree, None);
    assert_eq!(status.entries[0].unstaged, Some(Change::Unmerged));
    assert!(matches!(
        fixture.repository.commit("merge", &status.revision),
        Err(Error::OperationInProgress("merge"))
    ));
    Ok(())
}

#[test]
fn preview_limits_stdout_for_tracked_and_new_files() -> TestResult {
    let fixture = Fixture::committed()?;
    let text = "long line\n".repeat(100_000);
    fixture.write("tracked.txt", &text)?;
    fixture.write("new.txt", &text)?;
    for kind in [DiffKind::Unstaged, DiffKind::Untracked] {
        let preview = fixture.repository.diff_prefix(kind, &[], 256)?;
        assert_eq!(preview.len(), 256);
        assert!(fixture.repository.diff(kind, &[])?.starts_with(&preview));
    }
    Ok(())
}

#[test]
fn previews_leave_a_busy_index_alone() -> TestResult {
    let fixture = Fixture::committed()?;
    fixture.write("new.txt", "hello\n")?;
    let lock = fixture.repository.root().join(".git/index.lock");
    fs::write(&lock, "busy")?;
    let entries = fixture.repository.entries()?;
    assert!(
        entries
            .iter()
            .any(|entry| entry.path == Path::new("new.txt"))
    );
    assert!(patch(&fixture, DiffKind::Untracked)?.contains("+hello"));
    assert_eq!(fs::read_to_string(lock)?, "busy");
    Ok(())
}

#[test]
fn compare_project_limits_paths_bytes_and_commit_input() -> TestResult {
    let fixture = Fixture::committed()?;
    let repo = &fixture.repository;
    let branches = repo.branches()?;
    let tip = &branches[0].commit;
    fixture.write("tracked.txt", "second\n")?;
    let preview = |dir: &str, limit| repo.compare_project(tip, Path::new(dir), limit);
    assert!(String::from_utf8(preview(".", 4096)?)?.contains("+second"));
    assert!(preview("subdir", 4096)?.is_empty());
    assert_eq!(preview(".", 10)?.len(), 10);
    assert!(preview("../", 100).is_err());
    assert!(repo.compare_project("--stat", Path::new("."), 100).is_err());
    Ok(())
}
