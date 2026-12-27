mod support;

use rexcode_git::{Error, Revision};
use support::{Fixture, TestResult, git, paths};

fn staged(fixture: &Fixture, contents: &str) -> Result<Revision, Box<dyn std::error::Error>> {
    fixture.write("tracked.txt", contents)?;
    Ok(fixture.repository.stage(&paths(&["tracked.txt"]), None)?)
}

#[test]
fn signs_off_once_as_the_committer() -> TestResult {
    let fixture = Fixture::committed()?;
    let revision = staged(&fixture, "two\n")?;
    let commit = fixture
        .repository
        .commit("fix: two\n\nDetails.\n", &revision)?;

    let root = &fixture.root;
    assert_eq!(git(root, &["rev-parse", "main"])?, commit);
    let committer = git(root, &["log", "-1", "--format=%cn <%ce>"])?;
    let expected = format!("fix: two\n\nDetails.\n\nSigned-off-by: {committer}");
    assert_eq!(git(root, &["log", "-1", "--format=%B"])?, expected);

    let revision = staged(&fixture, "three\n")?;
    let message = format!("three\n\nSigned-off-by: {committer}");
    fixture.repository.commit(&message, &revision)?;
    assert_eq!(git(root, &["log", "-1", "--format=%B"])?, message);
    assert!(git(root, &["status", "--porcelain"])?.is_empty());
    Ok(())
}

#[test]
fn commits_on_an_unborn_branch() -> TestResult {
    let fixture = Fixture::empty()?;
    let empty = fixture.repository.revision()?;
    assert!(matches!(
        fixture.repository.commit("first", &empty),
        Err(Error::NothingStaged)
    ));
    let revision = staged(&fixture, "one\n")?;
    let commit = fixture.repository.commit("first", &revision)?;
    assert_eq!(git(&fixture.root, &["rev-parse", "main"])?, commit);
    Ok(())
}

#[test]
fn refuses_changes_since_review() -> TestResult {
    let fixture = Fixture::committed()?;
    let reviewed = staged(&fixture, "two\n")?;
    staged(&fixture, "three\n")?;
    let head = git(&fixture.root, &["rev-parse", "HEAD"])?;
    assert!(matches!(
        fixture.repository.commit("two", &reviewed),
        Err(Error::Stale { .. })
    ));

    // The same commit and index on another branch is also a different review.
    let reviewed = fixture.repository.revision()?;
    git(&fixture.root, &["switch", "--quiet", "-c", "other"])?;
    assert!(matches!(
        fixture.repository.commit("three", &reviewed),
        Err(Error::Stale { .. })
    ));
    assert_eq!(git(&fixture.root, &["rev-parse", "HEAD"])?, head);
    Ok(())
}

#[test]
fn rejects_empty_input() -> TestResult {
    let fixture = Fixture::committed()?;
    let clean = fixture.repository.revision()?;
    assert!(matches!(
        fixture.repository.commit("nothing", &clean),
        Err(Error::NothingStaged)
    ));
    assert!(matches!(
        fixture.repository.commit(" \n", &clean),
        Err(Error::EmptyMessage)
    ));
    Ok(())
}

#[test]
fn hooks_can_block_the_commit() -> TestResult {
    let fixture = Fixture::committed()?;
    let revision = staged(&fixture, "two\n")?;
    let head = revision.head.clone();

    fixture.hook("pre-commit", "echo blocked >&2; exit 1")?;
    assert!(matches!(
        fixture.repository.commit("two", &revision),
        Err(Error::Failed { .. })
    ));

    fixture.hook("pre-commit", "echo extra > extra.txt; git add extra.txt")?;
    assert!(matches!(
        fixture.repository.commit("two", &revision),
        Err(Error::HookChangedIndex)
    ));
    assert_eq!(fixture.repository.revision()?.head, head);
    Ok(())
}

#[test]
fn keeps_message_edits_from_hooks() -> TestResult {
    let fixture = Fixture::committed()?;
    let revision = staged(&fixture, "two\n")?;
    fixture.hook("commit-msg", "echo 'Change-Id: 1' >> \"$1\"")?;
    fixture.repository.commit("two", &revision)?;
    assert!(git(&fixture.root, &["log", "-1", "--format=%B"])?.ends_with("Change-Id: 1"));
    Ok(())
}

#[test]
fn revision_tokens_round_trip() -> TestResult {
    let fixture = Fixture::committed()?;
    let revision = fixture.repository.revision()?;
    assert_eq!(revision.to_string().parse::<Revision>()?, revision);
    for token in ["", "unborn:abc", "zz:abc:", "unborn:abc:main"] {
        assert!(token.parse::<Revision>().is_err(), "accepted {token}");
    }
    Ok(())
}

#[test]
fn hook_switching_branch_invalidates_review() -> TestResult {
    let fixture = Fixture::committed()?;
    git(&fixture.root, &["branch", "other"])?;
    let revision = staged(&fixture, "edited")?;
    fixture.hook("pre-commit", "git symbolic-ref HEAD refs/heads/other")?;
    assert!(matches!(
        fixture.repository.commit("fix: edit", &revision),
        Err(Error::Stale { .. })
    ));
    assert_eq!(
        git(&fixture.root, &["rev-parse", "main"])?,
        git(&fixture.root, &["rev-parse", "other"])?
    );
    Ok(())
}
