//! Uses a shell script in place of `gh`, so no network or account is needed.

mod support;

use std::fs;

use rexcode_git::{Error, GitHub};
use support::{Fixture, TestResult};

fn fake(fixture: &Fixture, script: &str) -> std::io::Result<GitHub> {
    let path = fixture.directory.path().join("gh.sh");
    fs::write(&path, script)?;
    Ok(GitHub::with_command(
        &fixture.repository,
        "/bin/sh",
        vec![path.into_os_string()],
    ))
}

#[test]
fn reads_issues_with_a_fixed_query() -> TestResult {
    let fixture = Fixture::committed()?;
    let github = fake(
        &fixture,
        r#"printf '%s\n' "$*" > ../arguments
echo '[{"number":7,"title":"Bug","state":"OPEN","url":"u","author":{"login":"a"},"labels":[{"name":"bug"}],"updatedAt":"t"}]'"#,
    )?;
    let issues = github.issues(5)?;
    assert_eq!(issues[0].number, 7);
    assert_eq!(issues[0].labels[0].name, "bug");
    assert_eq!(issues[0].body, None);
    assert_eq!(
        fs::read_to_string(fixture.directory.path().join("arguments"))?,
        "issue list --limit 5 --json number,title,state,url,author,labels,updatedAt\n"
    );
    Ok(())
}

#[test]
fn reads_a_pull_request() -> TestResult {
    let fixture = Fixture::committed()?;
    let github = fake(
        &fixture,
        r#"echo '{"number":3,"title":"Change","state":"OPEN","url":"u","author":null,"headRefName":"topic","baseRefName":"main","isDraft":true,"reviewDecision":"","updatedAt":"t","body":"text"}'"#,
    )?;
    let pull = github.pull_request(3)?;
    assert_eq!(pull.head_ref_name, "topic");
    assert!(pull.is_draft);
    assert_eq!(pull.body.as_deref(), Some("text"));
    Ok(())
}

#[test]
fn keeps_failing_and_pending_checks() -> TestResult {
    let fixture = Fixture::committed()?;
    for status in [0, 1, 8] {
        let github = fake(
            &fixture,
            &format!(
                r#"echo '[{{"name":"test","state":"FAILURE","bucket":"fail","link":"l","workflow":"ci","startedAt":"s","completedAt":"c"}}]'
exit {status}"#
            ),
        )?;
        assert_eq!(github.checks(1)?[0].bucket, "fail");
    }
    let github = fake(
        &fixture,
        "echo \"no checks reported on the 'topic' branch\" >&2; exit 1",
    )?;
    assert!(github.checks(1)?.is_empty());
    Ok(())
}

#[test]
fn reports_command_failures() -> TestResult {
    let fixture = Fixture::committed()?;
    let github = fake(&fixture, "echo 'not logged in' >&2; exit 4")?;
    assert!(matches!(
        github.checks(1),
        Err(Error::Failed {
            status: Some(4),
            ..
        })
    ));
    assert!(matches!(github.issue(1), Err(Error::Failed { .. })));

    let github = fake(&fixture, "echo nonsense")?;
    assert!(matches!(github.pull_requests(1), Err(Error::Json(_))));
    Ok(())
}
