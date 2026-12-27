use std::error::Error as StdError;
use std::fs;
use std::sync::atomic::AtomicBool;

use rexcode_workspace::actions::{self, Approvals, Ending};
use rexcode_workspace::{Error, Workspace};
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn StdError>>;

struct Fixture {
    temporary: TempDir,
    workspace: Workspace,
    approvals: Approvals,
}

impl Fixture {
    fn new(script: &str, timeout: u64) -> Result<Self, Box<dyn StdError>> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path().join("project");
        fs::create_dir_all(root.join(".rexcode"))?;
        fs::create_dir_all(root.join("sub"))?;
        let workspace = Workspace::open(&root)?;
        let approvals = Approvals::open(temporary.path().join("state"), &workspace)?;
        let fixture = Self {
            temporary,
            workspace,
            approvals,
        };
        fixture.declare(script, timeout)?;
        Ok(fixture)
    }

    fn declare(&self, script: &str, timeout: u64) -> TestResult {
        let config = serde_json::json!({"actions": [{
            "name": "check",
            "argv": ["sh", "-c", script],
            "directory": "sub",
            "timeout_seconds": timeout,
        }]});
        fs::write(
            self.temporary.path().join("project/.rexcode/actions.json"),
            config.to_string(),
        )?;
        Ok(())
    }

    fn approve(&self) -> TestResult {
        let digest = actions::find(&self.workspace, "check")?.digest()?;
        self.approvals.approve(&self.workspace, "check", &digest)?;
        Ok(())
    }

    fn run(&self, cancel: bool) -> rexcode_workspace::Result<actions::Report> {
        let cancel = AtomicBool::new(cancel);
        actions::run(&self.workspace, &self.approvals, "check", &cancel)
    }
}

#[test]
fn needs_approval_of_the_current_definition() -> TestResult {
    let fixture = Fixture::new("touch ran; echo out; echo err >&2", 30)?;
    assert!(matches!(fixture.run(false), Err(Error::NotApproved { .. })));
    let ran = fixture.temporary.path().join("project/sub/ran");
    assert!(!ran.exists());

    fixture.approve()?;
    let report = fixture.run(false)?;
    assert!(report.succeeded());
    assert_eq!((&*report.stdout, &*report.stderr), ("out\n", "err\n"));
    assert!(ran.exists());

    let reviewed = actions::find(&fixture.workspace, "check")?.digest()?;
    fixture.declare("echo changed", 30)?;
    assert!(matches!(fixture.run(false), Err(Error::NotApproved { .. })));
    assert!(
        fixture
            .approvals
            .approve(&fixture.workspace, "check", &reviewed)
            .is_err()
    );

    fixture.approve()?;
    fixture.approvals.revoke(&fixture.workspace, "check")?;
    assert!(matches!(fixture.run(false), Err(Error::NotApproved { .. })));
    Ok(())
}

#[test]
fn stops_on_timeout_and_cancellation() -> TestResult {
    let fixture = Fixture::new("sleep 30 & sleep 30", 1)?;
    fixture.approve()?;
    assert_eq!(fixture.run(false)?.ending, Ending::TimedOut);
    assert_eq!(fixture.run(true)?.ending, Ending::Cancelled);
    Ok(())
}

#[test]
fn bounds_output() -> TestResult {
    let fixture = Fixture::new("head -c 1000000 /dev/zero", 30)?;
    fixture.approve()?;
    let report = fixture.run(false)?;
    assert!(report.truncated);
    assert_eq!(report.stdout.len(), 256 * 1024);
    Ok(())
}

#[test]
fn refuses_approvals_inside_the_project() -> TestResult {
    let fixture = Fixture::new("true", 30)?;
    let inside = fixture.temporary.path().join("project/state");
    assert!(Approvals::open(inside, &fixture.workspace).is_err());
    Ok(())
}
