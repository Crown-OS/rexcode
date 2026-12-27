//! Command lines and strict result parsing for the two agents.

use std::ffi::OsString;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;

use crate::{Finding, Review, Task};

const SCHEMA: &str = r#"{
  "type": "object",
  "additionalProperties": false,
  "required": ["revision", "findings"],
  "properties": {
    "revision": { "type": "string" },
    "findings": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["severity", "file", "reproduction", "impact"],
        "properties": {
          "severity": { "type": "string", "enum": ["low", "medium", "high", "critical"] },
          "file": { "type": "string" },
          "reproduction": { "type": "string" },
          "impact": { "type": "string" }
        }
      }
    }
  }
}"#;

/// A writer with file tools only. Edits are pre-approved for owned paths and
/// everything else that needs permission is denied.
pub(crate) fn writer_argv(prefix: &[OsString], task: &Task) -> Vec<OsString> {
    let mut argv = prefix.to_vec();
    argv.extend(
        [
            "-p",
            "--output-format",
            "json",
            "--tools",
            "Read,Edit,Write,Glob,Grep",
            "--permission-mode",
            "dontAsk",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-session-persistence",
            "--setting-sources",
            "user",
            "--settings",
            r#"{"disableAllHooks":true}"#,
            "--allowedTools",
            "Read(./**)",
        ]
        .map(OsString::from),
    );
    for file in &task.files {
        let rule = if file.ends_with('/') {
            format!("Edit(./{file}**)")
        } else {
            format!("Edit(./{file})")
        };
        argv.push(rule.into());
    }
    argv
}

pub(crate) fn writer_prompt(task: &Task) -> String {
    format!(
        "Task id: {}\nEdit only these paths: {}\nDo not commit; the runner commits and checks.\n\n{}\n",
        task.id,
        task.files.join(", "),
        task.prompt
    )
}

pub(crate) fn check_writer_result(output: &str) -> Result<()> {
    let result: Value = serde_json::from_str(output.trim()).context("invalid Claude result")?;
    ensure!(
        result["type"] == "result"
            && result["subtype"] == "success"
            && result["is_error"] == Value::Bool(false),
        "Claude did not report success"
    );
    Ok(())
}

pub(crate) fn critic_argv(prefix: &[OsString], schema: &Path, answer: &Path) -> Vec<OsString> {
    let mut argv = prefix.to_vec();
    argv.extend(
        [
            "exec",
            "--sandbox",
            "read-only",
            "--ephemeral",
            "--output-schema",
        ]
        .map(Into::into),
    );
    argv.push(schema.into());
    argv.push("--output-last-message".into());
    argv.push(answer.into());
    argv.push("-".into());
    argv
}

pub(crate) fn schema() -> &'static str {
    SCHEMA
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    revision: String,
    findings: Vec<Finding>,
}

/// Accepts only a well formed critique of exactly `revision`.
pub(crate) fn parse_review(answer: &[u8], revision: &str) -> Result<Review> {
    let answer: Answer = serde_json::from_slice(answer).context("invalid Codex critique")?;
    ensure!(
        answer.revision == revision,
        "Codex critiqued another revision"
    );
    Ok(Review {
        revision: answer.revision,
        findings: answer.findings,
        accepted: false,
    })
}
