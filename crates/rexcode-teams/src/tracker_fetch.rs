//! Explicit, read-only tracker refreshes. No automatic requests, shell commands,
//! mutations, or authentication prompts. Uses installed trusted gh/curl programs.
//! Linear personal API keys enter only on stdin; they never enter logs or argv.
//! Official API: https://linear.app/developers/graphql

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use serde_json::{Value, json};

const MAX_OUTPUT: usize = 2 * 1024 * 1024;
const MAX_PAGE: usize = 100;
const TIMEOUT: Duration = Duration::from_secs(30);

pub struct LinearPage {
    /// Original response for Inbox::import; never assumes a complete snapshot.
    pub bytes: Vec<u8>,
    /// A cursor for an explicit subsequent fetch, when another page exists.
    pub next_cursor: Option<String>,
}

fn page_limit(limit: usize) -> Result<()> {
    ensure!(
        (1..=MAX_PAGE).contains(&limit),
        "tracker page limit must be 1 to {MAX_PAGE}"
    );
    Ok(())
}

fn github_args(repo: &str, limit: usize) -> Result<Vec<String>> {
    page_limit(limit)?;
    let valid = |part: &str| {
        !part.is_empty()
            && !part.starts_with('-')
            && !matches!(part, "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    let mut parts = repo.split('/');
    ensure!(
        repo.len() <= 256
            && parts.next().is_some_and(valid)
            && parts.next().is_some_and(valid)
            && parts.next().is_none(),
        "GitHub repository must be owner/name"
    );
    Ok(vec![
        "issue".into(),
        "list".into(),
        "--repo".into(),
        format!("github.com/{repo}"),
        "--state".into(),
        "all".into(),
        "--limit".into(),
        limit.to_string(),
        "--json".into(),
        "number,title,url,state,labels,updatedAt".into(),
    ])
}

/// Fetch one bounded list of issues using gh's existing GitHub.com authentication.
/// This is a partial snapshot even when fewer than limit issues are returned.
pub fn fetch_github(repo: &str, limit: usize) -> Result<Vec<u8>> {
    let mut command = Command::new("gh");
    command
        .args(github_args(repo, limit)?)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_PAGER", "cat")
        .env_remove("GH_HOST")
        .env_remove("LINEAR_API_KEY");
    let bytes = run_bounded(command, b"", TIMEOUT, MAX_OUTPUT)?;
    let data: Value = serde_json::from_slice(&bytes).context("invalid GitHub issue response")?;
    ensure!(
        data.as_array().is_some_and(|rows| rows.len() <= limit),
        "invalid GitHub issue list"
    );
    Ok(bytes)
}

const QUERY: &str = "query RexcodeIssues($team: String!, $first: Int!, $after: String) {
    issues(filter: { team: { key: { eq: $team } } }, first: $first, after: $after) {
        nodes {
            identifier title url updatedAt team { key } state { name type }
            labels(first: 64) { nodes { name } pageInfo { hasNextPage } }
        }
        pageInfo { hasNextPage endCursor }
    }
}";

fn linear_query(team_key: &str, limit: usize, cursor: Option<&str>) -> Result<String> {
    page_limit(limit)?;
    ensure!(
        !team_key.is_empty()
            && team_key.len() <= 64
            && team_key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "Linear team key must contain only letters, digits, hyphen or underscore"
    );
    if let Some(cursor) = cursor {
        ensure!(
            !cursor.is_empty() && cursor.len() <= 2048 && !cursor.chars().any(char::is_control),
            "invalid Linear cursor"
        );
    }
    Ok(serde_json::to_string(&json!({
        "query": QUERY,
        "variables": { "team": team_key, "first": limit, "after": cursor }
    }))?)
}

/// Curl supports reading each request header from stdin with --header @-.
/// Only the raw personal API key format is accepted, never a user-supplied header.
fn linear_header(key: &str) -> Result<String> {
    ensure!(
        !key.is_empty()
            && key.len() <= 512
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
        "LINEAR_API_KEY is not a supported personal API key"
    );
    Ok(format!("Authorization: {key}\n"))
}

fn linear_command(body: &str) -> Command {
    let mut command = Command::new("curl");
    command.args([
        // --disable must be first: ignore .curlrc, including redirect or logging directives.
        "--disable",
        "--silent",
        "--fail",
        "--no-location",
        "--max-redirs",
        "0",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--tlsv1.2",
        "--noproxy",
        "*",
        "--connect-timeout",
        "5",
        "--max-time",
        "25",
        "--max-filesize",
        "2097152",
        "--header",
        "@-",
        "--header",
        "Content-Type: application/json",
        "--data-binary",
        body,
        "https://api.linear.app/graphql",
    ]);
    command.env_remove("LINEAR_API_KEY");
    command
}

fn parse_linear_page(bytes: Vec<u8>, team_key: &str, limit: usize) -> Result<LinearPage> {
    let json: Value = serde_json::from_slice(&bytes).context("invalid Linear issue response")?;
    if let Some(errors) = json.get("errors") {
        ensure!(
            errors.as_array().is_some_and(Vec::is_empty),
            "Linear returned GraphQL errors"
        );
    }
    let issues = json
        .pointer("/data/issues")
        .context("Linear response is missing issues")?;
    let nodes = issues
        .get("nodes")
        .and_then(Value::as_array)
        .context("Linear response is missing issue nodes")?;
    ensure!(nodes.len() <= limit, "Linear exceeded requested page limit");
    ensure!(
        nodes
            .iter()
            .all(|node| node.pointer("/team/key").and_then(Value::as_str) == Some(team_key)),
        "Linear returned issues from outside the requested team"
    );
    let info = issues
        .get("pageInfo")
        .context("Linear response is missing page information")?;
    let has_more = info
        .get("hasNextPage")
        .and_then(Value::as_bool)
        .context("invalid Linear page information")?;
    let next_cursor = if has_more {
        let cursor = info
            .get("endCursor")
            .and_then(Value::as_str)
            .context("Linear response is missing a next cursor")?;
        ensure!(
            !cursor.is_empty() && cursor.len() <= 2048 && !cursor.chars().any(char::is_control),
            "invalid Linear next cursor"
        );
        Some(cursor.to_owned())
    } else {
        None
    };
    Ok(LinearPage { bytes, next_cursor })
}

/// Fetch one explicit page of a Linear team's issues. Supply a personal read-only
/// API key via LINEAR_API_KEY. The key is not persisted. The caller must associate
/// import with its own workspace-qualified source key, not merely a team name.
pub fn fetch_linear(team_key: &str, limit: usize, cursor: Option<&str>) -> Result<LinearPage> {
    let body = linear_query(team_key, limit, cursor)?;
    let key = std::env::var("LINEAR_API_KEY")
        .context("set a read-only Linear personal key in LINEAR_API_KEY")?;
    let header = linear_header(&key)?;
    let bytes = run_bounded(
        linear_command(&body),
        header.as_bytes(),
        TIMEOUT,
        MAX_OUTPUT,
    )?;
    parse_linear_page(bytes, team_key, limit)
}

// Keep request bytes in memory, never create process logs. Reserve the child
// group ID with waitid until descendants have been terminated, matching this
// crate's process-group handling for ordinary jobs.
struct Group(Option<Child>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
            let _ = child.wait();
        }
    }
}

fn run_bounded(
    mut command: Command,
    input: &[u8],
    timeout: Duration,
    limit: usize,
) -> Result<Vec<u8>> {
    // Only a short header is written; it fits into the initial pipe buffer.
    ensure!(input.len() <= 1024, "tracker request header too large");
    let started = Instant::now();
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .context("could not start tracker client")?;
    let mut group = Group(Some(child));
    let child = group.0.as_mut().context("missing tracker process")?;
    let pid = Pid::from_child(child);
    let mut stdin = child
        .stdin
        .take()
        .context("missing tracker process stdin")?;
    stdin
        .write_all(input)
        .context("could not send tracker request")?;
    drop(stdin);
    let stdout = child
        .stdout
        .take()
        .context("missing tracker process stdout")?;
    let reader = thread::Builder::new()
        .name("tracker-response".into())
        .spawn(move || -> Result<Vec<u8>> {
            let mut bytes = Vec::new();
            stdout
                .take(limit as u64 + 1)
                .read_to_end(&mut bytes)
                .context("could not read tracker response")?;
            ensure!(bytes.len() <= limit, "tracker response exceeded byte limit");
            Ok(bytes)
        })?;
    let flags = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    let mut status = None;
    let mut output = None;
    let mut reader = Some(reader);
    loop {
        if status.is_none() && waitid(WaitId::Pid(pid), flags)?.is_some() {
            let _ = kill_process_group(pid, Signal::KILL);
            status = Some(group.0.take().context("missing tracker process")?.wait()?);
        }
        if reader.as_ref().is_some_and(|handle| handle.is_finished()) {
            output = Some(
                reader
                    .take()
                    .context("missing tracker reader")?
                    .join()
                    .map_err(|_| anyhow::anyhow!("tracker reader failed"))??,
            );
        }
        if let (Some(exit), Some(bytes)) = (status, output.as_ref()) {
            ensure!(
                exit.success(),
                "tracker request failed ({exit}); verify authentication and connectivity"
            );
            return Ok(bytes.clone());
        }
        ensure!(started.elapsed() < timeout, "tracker request timed out");
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_are_scoped_read_only_and_bounded() -> Result<()> {
        let args = github_args("Org/Repo", 25)?;
        assert_eq!(
            args[0..4],
            ["issue", "list", "--repo", "github.com/Org/Repo"]
        );
        assert!(github_args("https://evil/repo", 1).is_err());
        assert!(github_args("a/--repo", 1).is_err());
        assert!(github_args("a/b", 101).is_err());
        let body = linear_query("ENG", 25, Some("opaque\"value"))?;
        let json: Value = serde_json::from_str(&body)?;
        assert_eq!(json["query"], QUERY);
        assert_eq!(json["variables"]["team"], "ENG");
        assert_eq!(json["variables"]["first"], 25);
        assert_eq!(json["variables"]["after"], "opaque\"value");
        assert!(linear_query("x\nquery", 5, None).is_err());
        assert!(linear_query("ENG", 0, None).is_err());
        assert!(linear_header("x\r\nHost: other").is_err());
        let key = "lin_api_dummy_key";
        let header = linear_header(key)?;
        assert_eq!(header, "Authorization: lin_api_dummy_key\n");
        let command = linear_command(&body);
        let args: Vec<_> = command.get_args().map(|v| v.to_string_lossy()).collect();
        assert_eq!(args[0], "--disable");
        assert!(args.contains(&"@-".into()));
        assert!(args.contains(&"--no-location".into()));
        assert!(!args.iter().any(|arg| arg.contains(key)));
        Ok(())
    }

    #[test]
    fn response_requires_scoped_valid_page() -> Result<()> {
        let body = br#"{"data":{"issues":{"nodes":[{"team":{"key":"ENG"}}],"pageInfo":{"hasNextPage":true,"endCursor":"more"}}}}"#.to_vec();
        let page = parse_linear_page(body.clone(), "ENG", 1)?;
        assert_eq!(page.bytes, body);
        assert_eq!(page.next_cursor.as_deref(), Some("more"));
        assert!(parse_linear_page(body, "OTHER", 1).is_err());
        assert!(parse_linear_page(br#"{"data":{"issues":{"nodes":[],"pageInfo":{"hasNextPage":false}}},"errors":[{}]}"#.to_vec(),"ENG",1).is_err());
        assert!(
            parse_linear_page(
                br#"{"data":{"issues":{"nodes":[],"pageInfo":{"hasNextPage":true}}}}"#.to_vec(),
                "ENG",
                1
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn subprocess_bounds_and_no_logging() -> Result<()> {
        // Local dummy programs only; this test never starts gh or curl.
        let output = run_bounded(Command::new("cat"), b"dummy", Duration::from_secs(2), 5)?;
        assert_eq!(output, b"dummy");
        assert!(run_bounded(Command::new("cat"), b"dummy", Duration::from_secs(2), 4).is_err());
        let mut command = Command::new("sleep");
        command.arg("5");
        assert!(run_bounded(command, b"", Duration::from_millis(60), 10).is_err());
        Ok(())
    }
}
