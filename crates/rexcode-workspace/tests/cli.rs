use std::error::Error as StdError;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

type TestResult = Result<(), Box<dyn StdError>>;

fn cli(root: &Path, words: &[&str], input: &str) -> Result<Output, Box<dyn StdError>> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rexcode-workspace"))
        .arg(root)
        .args(words)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes())?;
    }
    Ok(child.wait_with_output()?)
}

#[test]
fn saves_and_reports_conflicts() -> TestResult {
    let root = tempfile::tempdir()?;
    let created = cli(root.path(), &["save", "note", "--new"], "one")?;
    assert!(created.status.success());

    let read = cli(root.path(), &["read", "note"], "")?;
    let document: serde_json::Value = serde_json::from_slice(&read.stdout)?;
    assert_eq!(document["text"], "one");

    let conflict = cli(root.path(), &["save", "note", "--new"], "two")?;
    assert_eq!(conflict.status.code(), Some(2));
    assert_eq!(fs::read_to_string(root.path().join("note"))?, "one");

    let usage = cli(root.path(), &["unknown"], "")?;
    assert_eq!(usage.status.code(), Some(1));
    Ok(())
}
