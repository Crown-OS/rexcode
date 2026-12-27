use std::error::Error as StdError;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use rexcode_workspace::{ChangeKind, Error, Revision, SearchOptions, Workspace};
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn StdError>>;

/// A project beside a directory that it must never reach.
fn project() -> Result<(TempDir, Workspace), Box<dyn StdError>> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path().join("project");
    fs::create_dir_all(root.join("src"))?;
    fs::create_dir_all(root.join(".git"))?;
    fs::create_dir_all(temporary.path().join("outside"))?;
    fs::write(root.join("src/main.rs"), "fn main() {}\n// Needle\n")?;
    fs::write(root.join(".git/config"), "needle")?;
    fs::write(temporary.path().join("outside/secret"), "needle")?;
    symlink("../outside", root.join("escape"))?;
    symlink("src/main.rs", root.join("alias"))?;
    symlink(".git", root.join("hidden"))?;
    let workspace = Workspace::open(&root)?;
    Ok((temporary, workspace))
}

#[test]
fn lists_without_git() -> TestResult {
    let (_temporary, workspace) = project()?;
    let paths: Vec<_> = workspace
        .list("")?
        .entries
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    assert_eq!(paths, ["alias", "escape", "hidden", "src"]);
    Ok(())
}

#[test]
fn contains_reads_and_writes() -> TestResult {
    let (temporary, workspace) = project()?;
    for path in [
        "../outside/secret",
        "escape/secret",
        "alias",
        "hidden/config",
        ".git/config",
    ] {
        assert!(workspace.read(path).is_err(), "read {path}");
        assert!(workspace.save(path, "x", None).is_err(), "saved {path}");
    }
    assert!(workspace.save("escape/new", "x", None).is_err());
    assert!(!temporary.path().join("outside/new").exists());
    assert!(workspace.list("escape").is_err());
    assert!(workspace.watch("escape").is_err());
    Ok(())
}

#[test]
fn saves_only_at_the_expected_revision() -> TestResult {
    let (temporary, workspace) = project()?;
    let file = temporary.path().join("project/src/main.rs");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o750))?;
    let document = workspace.read("src/main.rs")?;
    let saved = workspace.save("src/main.rs", "new\n", Some(&document.revision))?;
    assert_eq!(saved.revision, Revision::of(b"new\n"));
    assert_eq!(fs::read_to_string(&file)?, "new\n");
    assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o777, 0o750);

    let stale = workspace.save("src/main.rs", "lost", Some(&document.revision));
    assert!(matches!(
        stale,
        Err(Error::Conflict { current: Some(current) }) if current == saved.revision
    ));
    assert!(matches!(
        workspace.save("src/main.rs", "lost", None),
        Err(Error::Conflict { current: Some(_) })
    ));
    assert!(matches!(
        workspace.save("missing", "lost", Some(&document.revision)),
        Err(Error::Conflict { current: None })
    ));
    assert_eq!(fs::read_to_string(&file)?, "new\n");
    assert_eq!(workspace.list("src")?.entries.len(), 1, "temporary left");

    workspace.save("src/added", "a", None)?;
    assert_eq!(workspace.read("src/added")?.text, "a");
    Ok(())
}

#[test]
fn concurrent_saves_have_one_winner() -> TestResult {
    let (_temporary, workspace) = project()?;
    let revision = workspace.read("src/main.rs")?.revision;
    let wins = std::thread::scope(|scope| {
        let saves: Vec<_> = (0..8)
            .map(|index| {
                let (workspace, revision) = (&workspace, &revision);
                scope.spawn(move || {
                    workspace
                        .save("src/main.rs", &index.to_string(), Some(revision))
                        .is_ok()
                })
            })
            .collect();
        saves
            .into_iter()
            .filter_map(|save| save.join().ok())
            .filter(|won| *won)
            .count()
    });
    assert_eq!(wins, 1);
    Ok(())
}

#[test]
fn keeps_read_only_and_binary_files() -> TestResult {
    let (temporary, workspace) = project()?;
    let root = temporary.path().join("project");
    fs::write(root.join("locked"), "keep")?;
    fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o444))?;
    let result = workspace.save("locked", "x", Some(&Revision::of(b"keep")));
    assert!(matches!(result, Err(Error::ReadOnly(_))));

    fs::write(root.join("binary"), [0xff, 0xfe])?;
    assert!(matches!(workspace.read("binary"), Err(Error::NotText(_))));
    Ok(())
}

#[test]
fn searches_only_project_text() -> TestResult {
    let (_temporary, workspace) = project()?;
    assert!(
        workspace
            .search("needle", SearchOptions::default())?
            .matches
            .is_empty()
    );
    let found = workspace.search("needle", SearchOptions { ignore_case: true })?;
    assert_eq!(found.matches.len(), 1);
    assert_eq!(found.matches[0].path, "src/main.rs");
    assert_eq!(found.matches[0].line, Some(2));

    let named = workspace.search("main.rs", SearchOptions::default())?;
    assert_eq!(named.matches[0].line, None);
    Ok(())
}

#[test]
fn watches_net_changes() -> TestResult {
    let (temporary, workspace) = project()?;
    let root = temporary.path().join("project");
    let mut watcher = workspace.watch("src")?;
    assert!(watcher.poll()?.is_empty());

    fs::write(root.join("src/added"), "a")?;
    fs::write(root.join("src/main.rs"), "changed size")?;
    let changes: Vec<_> = watcher
        .poll()?
        .into_iter()
        .map(|change| (change.path, change.kind))
        .collect();
    assert_eq!(
        changes,
        [
            ("src/added".to_owned(), ChangeKind::Created),
            ("src/main.rs".to_owned(), ChangeKind::Modified),
        ]
    );

    fs::remove_dir_all(root.join("src"))?;
    let removed = watcher.poll()?;
    assert_eq!(removed.len(), 2);
    assert!(removed.iter().all(|c| c.kind == ChangeKind::Removed));
    Ok(())
}
