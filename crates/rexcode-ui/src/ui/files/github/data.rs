//! What one pull request review holds, and how it is read from `gh pr view`
//! and `gh pr diff`. Everything kept is bounded.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::thread;

use serde::Deserialize;

use super::{TIMEOUT, capture_start, clean, prepare};

/// The most of `gh pr view` that is read; more is an error, as cut JSON is
/// useless.
const MAX_VIEW_BYTES: u64 = 4 * 1024 * 1024;
/// The most of the patch that is read; the start of a longer one is shown.
const MAX_DIFF_BYTES: u64 = 1024 * 1024;
const MAX_DIFF_LINES: usize = 20_000;
const MAX_FILES: usize = 300;
const MAX_LINE_CHARS: usize = 1_000;
const MAX_BODY_LINES: usize = 200;
const MAX_ACTIVITY_BLOCKS: usize = 1_000;
const MAX_CHECKS: usize = 100;
/// GitHub's first page, which is all that `gh` is sure to list.
const PAGE: usize = 100;

const FIELDS: &str = "number,title,body,author,state,isDraft,url,headRefName,baseRefName,\
reviewDecision,additions,deletions,changedFiles,files,comments,reviews,commits,\
statusCheckRollup,labels";

/// Makes the `gh` command that the arguments are added to.
pub(super) type Source = Arc<dyn Fn() -> Command + Send + Sync>;

/// One paragraph line of the overview or the activity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Block {
    pub index: usize,
    pub heading: bool,
    pub text: Arc<str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Changed {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Details {
    pub title: String,
    pub url: String,
    pub overview: Vec<Block>,
    pub activity: Vec<Block>,
    pub files: Vec<Changed>,
    /// How many files GitHub says changed.
    pub changed: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LineKind {
    Header,
    Hunk,
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Line {
    pub kind: LineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: Arc<str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FileDiff {
    pub path: String,
    pub lines: Arc<[Line]>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Patch {
    pub files: Vec<FileDiff>,
    pub truncated: bool,
}

/// Either command may fail alone.
pub(super) struct Loaded {
    pub details: Result<Details, String>,
    pub patch: Result<Patch, String>,
}

/// Reads pull request `number` of the repository at `root`. This blocks, and
/// runs only `pr view` and `pr diff`, which change nothing.
pub(super) fn load(source: &Source, root: &Path, expected: u64, repo: &str) -> Loaded {
    let number = expected.to_string();
    let run = |arguments: &[&str], limit| {
        let mut command = source();
        command.args(arguments).args(["--repo", repo]);
        prepare(&mut command, root);
        capture_start(command, TIMEOUT, limit)
    };
    thread::scope(|scope| {
        let patch = scope.spawn(|| {
            let (bytes, cut) = run(&["pr", "diff", &number, "--color", "never"], MAX_DIFF_BYTES)?;
            Ok(parse_patch(&bytes, cut))
        });
        let details = run(&["pr", "view", &number, "--json", FIELDS], MAX_VIEW_BYTES).and_then(
            |(bytes, cut)| {
                if cut {
                    Err("This pull request is too large to read.".to_owned())
                } else {
                    parse_details(&bytes, repo, expected)
                }
            },
        );
        Loaded {
            details,
            patch: patch
                .join()
                .unwrap_or_else(|_| Err("gh could not be run.".into())),
        }
    })
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct View {
    number: u64,
    title: String,
    body: Option<String>,
    author: Option<Person>,
    state: String,
    is_draft: bool,
    url: String,
    head_ref_name: String,
    base_ref_name: String,
    review_decision: Option<String>,
    additions: u64,
    deletions: u64,
    changed_files: u64,
    files: Option<Vec<File>>,
    comments: Option<Vec<Said>>,
    reviews: Option<Vec<Said>>,
    commits: Option<Vec<Commit>>,
    status_check_rollup: Option<Vec<Check>>,
    labels: Option<Vec<Label>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Person {
    login: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct File {
    path: String,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
}

/// A comment or a review.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Said {
    author: Option<Person>,
    body: Option<String>,
    state: Option<String>,
    created_at: Option<String>,
    submitted_at: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Commit {
    oid: String,
    message_headline: String,
    committed_date: String,
    authors: Vec<Person>,
}

/// A check run, or an older commit status.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Check {
    name: Option<String>,
    context: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    state: Option<String>,
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

fn who(person: Option<&Person>) -> String {
    person
        .and_then(|p| {
            [&p.login, &p.name]
                .into_iter()
                .flatten()
                .find(|name| !name.is_empty())
        })
        .map_or_else(|| "unknown".to_owned(), |name| clean(name))
}

/// The date and minute of a timestamp such as `2026-01-02T03:04:05Z`.
fn when(time: &str) -> String {
    time.chars()
        .take(16)
        .map(|c| if c == 'T' { ' ' } else { c })
        .collect()
}

#[derive(Default)]
struct Blocks(Vec<Block>);

impl Blocks {
    fn push(&mut self, heading: bool, text: String) {
        self.0.push(Block {
            index: self.0.len(),
            heading,
            text: text.into(),
        });
    }

    /// One block per line that says something, so that only those in view are
    /// laid out.
    fn body(&mut self, body: &str) {
        let mut lines = body.lines().map(str::trim_end).filter(|l| !l.is_empty());
        for line in lines.by_ref().take(MAX_BODY_LINES) {
            self.push(false, shown(line.as_bytes()));
        }
        if lines.next().is_some() {
            self.push(false, "… The rest of this text is not shown.".into());
        }
    }
}

fn parse_details(bytes: &[u8], repo: &str, expected: u64) -> Result<Details, String> {
    let view: View = serde_json::from_slice(bytes)
        .map_err(|_| "gh returned a pull request that could not be read.".to_owned())?;
    if view.number == 0
        || view.number != expected
        || !super::identity::matches(repo, &view.url, super::Kind::Pulls, expected)
    {
        return Err("gh returned a pull request that could not be read.".into());
    }
    let title = format!("#{} {}", view.number, clean(&view.title));
    let overview = overview(&view, &title);
    let activity = activity(&view);
    Ok(Details {
        title,
        url: view.url,
        overview,
        activity,
        files: view
            .files
            .unwrap_or_default()
            .into_iter()
            .take(MAX_FILES)
            .map(|f| Changed {
                path: f.path,
                additions: f.additions,
                deletions: f.deletions,
            })
            .collect(),
        changed: view.changed_files,
    })
}

fn overview(view: &View, title: &str) -> Vec<Block> {
    let mut blocks = Blocks::default();
    blocks.push(true, title.to_owned());
    let state = match view.state.as_str() {
        "MERGED" => "Merged",
        "CLOSED" => "Closed",
        _ if view.is_draft => "Draft",
        _ => "Open",
    };
    blocks.push(false, format!("{state} · by {}", who(view.author.as_ref())));
    blocks.push(
        false,
        format!(
            "{} into {}",
            clean(&view.head_ref_name),
            clean(&view.base_ref_name)
        ),
    );
    blocks.push(
        false,
        format!(
            "+{} −{} in {} files",
            view.additions, view.deletions, view.changed_files
        ),
    );
    let decision = match view.review_decision.as_deref() {
        Some("APPROVED") => Some("Approved"),
        Some("CHANGES_REQUESTED") => Some("Changes requested"),
        Some("REVIEW_REQUIRED") => Some("Review required"),
        _ => None,
    };
    if let Some(decision) = decision {
        blocks.push(false, decision.to_owned());
    }
    let labels: Vec<_> = view
        .labels
        .iter()
        .flatten()
        .take(super::MAX_LABELS)
        .map(|l| clean(&l.name))
        .collect();
    if !labels.is_empty() {
        blocks.push(false, format!("Labels: {}", labels.join(", ")));
    }
    checks(
        &mut blocks,
        view.status_check_rollup.as_deref().unwrap_or_default(),
    );
    blocks.push(true, "Description".into());
    match view.body.as_deref().filter(|b| !b.trim().is_empty()) {
        Some(body) => blocks.body(body),
        None => blocks.push(false, "No description.".into()),
    }
    blocks.0
}

fn checks(blocks: &mut Blocks, checks: &[Check]) {
    if checks.is_empty() {
        blocks.push(true, "Checks: none reported".into());
        return;
    }
    let outcomes: Vec<(String, &str)> = checks
        .iter()
        .map(|check| {
            let name = check.name.as_deref().or(check.context.as_deref());
            // A run that has not completed has an empty conclusion.
            let result = [&check.conclusion, &check.state, &check.status]
                .into_iter()
                .flatten()
                .find(|r| !r.is_empty())
                .map_or("", String::as_str);
            let outcome = match result {
                "SUCCESS" | "NEUTRAL" | "SKIPPED" => "passed",
                "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED"
                | "STARTUP_FAILURE" => "failed",
                _ => "pending",
            };
            (clean(name.unwrap_or("unnamed")), outcome)
        })
        .collect();
    let passed = outcomes.iter().filter(|(_, o)| *o == "passed").count();
    let mut summary = format!("Checks: {passed} of {} passed", outcomes.len());
    if let Some((name, _)) = outcomes.iter().find(|(_, o)| *o == "failed") {
        summary.push_str(&format!(", {name} failed"));
    }
    blocks.push(true, summary);
    for (name, outcome) in outcomes.iter().take(MAX_CHECKS) {
        blocks.push(false, format!("{name} · {outcome}"));
    }
    if outcomes.len() > MAX_CHECKS {
        blocks.push(false, "… More checks are not shown.".into());
    }
}

/// Commits, comments and reviews, oldest first. The newest are kept.
fn activity(view: &View) -> Vec<Block> {
    let mut events: Vec<(&str, String, &str)> = Vec::new();
    let commits = view.commits.as_deref().unwrap_or_default();
    for commit in commits {
        let short: String = commit.oid.chars().take(7).collect();
        let heading = format!(
            "{} committed {short} {}",
            who(commit.authors.first()),
            clean(&commit.message_headline)
        );
        events.push((&commit.committed_date, heading, ""));
    }
    for comment in view.comments.iter().flatten() {
        let time = comment.created_at.as_deref().unwrap_or_default();
        let heading = format!("{} commented", who(comment.author.as_ref()));
        events.push((time, heading, comment.body.as_deref().unwrap_or_default()));
    }
    for review in view.reviews.iter().flatten() {
        let time = review.submitted_at.as_deref().unwrap_or_default();
        let verdict = match review.state.as_deref() {
            Some("APPROVED") => "approved",
            Some("CHANGES_REQUESTED") => "requested changes",
            Some("DISMISSED") => "had a review dismissed",
            Some("PENDING") => "has a pending review",
            _ => "reviewed",
        };
        let heading = format!("{} {verdict}", who(review.author.as_ref()));
        events.push((time, heading, review.body.as_deref().unwrap_or_default()));
    }
    events.sort_by_key(|event| event.0);

    // Newest first, until full.
    let mut kept = Vec::new();
    let mut count = 0;
    let mut left_out = false;
    for (time, heading, body) in events.into_iter().rev() {
        let mut blocks = Blocks::default();
        blocks.push(true, format!("{heading} · {}", when(time)));
        blocks.body(body);
        if count + blocks.0.len() > MAX_ACTIVITY_BLOCKS {
            left_out = true;
            break;
        }
        count += blocks.0.len();
        kept.push(blocks.0);
    }

    let mut blocks = Blocks::default();
    blocks.push(false, "Inline code comments are not shown.".into());
    if left_out {
        blocks.push(false, "Older activity is not shown.".into());
    }
    if commits.len() >= PAGE {
        blocks.push(false, "GitHub may have left out some commits.".into());
    }
    if kept.is_empty() {
        blocks.push(false, "No activity.".into());
    }
    for block in kept.into_iter().rev().flatten() {
        blocks.push(block.heading, block.text.to_string());
    }
    blocks.0
}

/// One display line: bounded, with tabs expanded and no control characters.
fn shown(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut chars = text.chars();
    let mut shown = String::with_capacity(text.len().min(MAX_LINE_CHARS));
    for c in chars.by_ref().take(MAX_LINE_CHARS) {
        match c {
            '\t' => shown.push_str("    "),
            c if c.is_control() => shown.push(' '),
            c => shown.push(c),
        }
    }
    if chars.next().is_some() {
        shown.push('…');
    }
    shown
}

/// Undoes Git's C style quoting of unusual paths, and drops the tab Git puts
/// after a path holding spaces.
fn unquote(path: &[u8]) -> String {
    let path = path.strip_suffix(b"\t").unwrap_or(path);
    let Some(inner) = path.strip_prefix(b"\"").and_then(|p| p.strip_suffix(b"\"")) else {
        return String::from_utf8_lossy(path).into_owned();
    };
    let mut bytes = Vec::with_capacity(inner.len());
    let mut rest = inner.iter().copied();
    while let Some(byte) = rest.next() {
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        match rest.next() {
            Some(b't') => bytes.push(b'\t'),
            Some(b'n') => bytes.push(b'\n'),
            Some(first @ b'0'..=b'7') => {
                let value = rest.by_ref().take(2).fold(u32::from(first - b'0'), |n, d| {
                    n * 8 + u32::from(d.wrapping_sub(b'0') & 7)
                });
                bytes.push(value as u8);
            }
            Some(other) => bytes.push(other),
            None => {}
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The path of a `+++` or `---` line, without its `a/` or `b/`.
fn side(path: &[u8]) -> Option<String> {
    let path = unquote(path);
    (path != "/dev/null").then(|| {
        path.strip_prefix("a/")
            .or_else(|| path.strip_prefix("b/"))
            .unwrap_or(&path)
            .to_owned()
    })
}

/// The new path named by a `diff --git` line, for files without `+++` lines.
fn header_path(names: &[u8]) -> String {
    let text = String::from_utf8_lossy(names);
    if let Some(at) = text.rfind(" \"b/") {
        return side(&text.as_bytes()[at + 1..]).unwrap_or_default();
    }
    text.rfind(" b/")
        .map_or_else(|| text.to_string(), |at| text[at + 3..].to_owned())
}

/// The first number of a range such as `+10,4`.
fn start(range: Option<&[u8]>) -> u32 {
    range
        .into_iter()
        .flatten()
        .skip(1)
        .take_while(|b| b.is_ascii_digit())
        .fold(0, |n: u32, b| {
            n.saturating_mul(10).saturating_add(u32::from(b - b'0'))
        })
}

fn parse_patch(mut bytes: &[u8], cut: bool) -> Patch {
    if cut {
        // The last line is not whole.
        let end = bytes.iter().rposition(|b| *b == b'\n');
        bytes = &bytes[..end.map_or(0, |end| end + 1)];
    }
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let mut patch = Patch {
        files: Vec::new(),
        truncated: cut,
    };
    let mut path = String::new();
    let mut lines: Vec<Line> = Vec::new();
    let mut in_file = false;
    let mut in_hunk = false;
    let (mut old, mut new) = (0_u32, 0_u32);
    let mut total = 0;
    let close = |files: &mut Vec<FileDiff>, path: &mut String, lines: &mut Vec<Line>| {
        files.push(FileDiff {
            path: std::mem::take(path),
            lines: std::mem::take(lines).into(),
        });
    };
    for raw in bytes.split(|b| *b == b'\n') {
        let header = raw.strip_prefix(b"diff --git ");
        let too_many = header.is_some() && in_file && patch.files.len() + 1 >= MAX_FILES;
        if total == MAX_DIFF_LINES || too_many {
            patch.truncated = true;
            break;
        }
        let (mut before, mut after) = (None, None);
        let kind = if let Some(names) = header {
            if in_file {
                close(&mut patch.files, &mut path, &mut lines);
            }
            path = header_path(names);
            in_file = true;
            in_hunk = false;
            LineKind::Header
        } else if !in_file {
            continue;
        } else if raw.starts_with(b"@@") {
            let mut ranges = raw.split(|b| *b == b' ').skip(1);
            old = start(ranges.next());
            new = start(ranges.next());
            in_hunk = true;
            LineKind::Hunk
        } else if !in_hunk {
            if let Some(name) = raw.strip_prefix(b"+++ ") {
                path = side(name).unwrap_or(path);
            } else if let Some(name) = raw.strip_prefix(b"--- ") {
                // Replaced by the new name, unless the file was deleted.
                path = side(name).unwrap_or(path);
            } else if let Some(name) = raw.strip_prefix(b"rename to ") {
                path = unquote(name);
            }
            LineKind::Header
        } else {
            match raw.first() {
                Some(b'+') => {
                    after = Some(new);
                    new = new.saturating_add(1);
                    LineKind::Added
                }
                Some(b'-') => {
                    before = Some(old);
                    old = old.saturating_add(1);
                    LineKind::Removed
                }
                Some(b'\\') => LineKind::Header,
                _ => {
                    before = Some(old);
                    after = Some(new);
                    old = old.saturating_add(1);
                    new = new.saturating_add(1);
                    LineKind::Context
                }
            }
        };
        lines.push(Line {
            kind,
            old: before,
            new: after,
            text: shown(raw.strip_suffix(b"\r").unwrap_or(raw)).into(),
        });
        total += 1;
    }
    if in_file {
        close(&mut patch.files, &mut path, &mut lines);
    }
    patch
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in super::super) const VIEW: &str = r#"{
        "number":7,"title":"Add primitives","body":"First line\n\n\tSecond","author":{"login":"sam"},
        "state":"OPEN","isDraft":false,"url":"https://github.com/o/r/pull/7",
        "headRefName":"primitives","baseRefName":"main","reviewDecision":"CHANGES_REQUESTED",
        "additions":2,"deletions":1,"changedFiles":2,
        "files":[{"path":"a.rs","additions":1,"deletions":1},{"path":"new file.md","additions":1,"deletions":0}],
        "comments":[{"author":{"login":"kim"},"body":"Looks close","createdAt":"2026-01-03T10:00:00Z"}],
        "reviews":[{"author":{"login":"lee"},"body":"","state":"APPROVED","submittedAt":"2026-01-04T10:00:00Z"}],
        "commits":[{"oid":"0123456789","messageHeadline":"Start","committedDate":"2026-01-02T10:00:00Z","authors":[{"login":"","name":"Sam"}]}],
        "statusCheckRollup":[{"__typename":"CheckRun","name":"Build","status":"COMPLETED","conclusion":"SUCCESS"},
            {"__typename":"CheckRun","name":"Tests","status":"COMPLETED","conclusion":"FAILURE"},
            {"__typename":"CheckRun","name":"Docs","status":"IN_PROGRESS","conclusion":""}],
        "labels":[{"name":"ui"}]}"#;

    pub(in super::super) const DIFF: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -4,2 +4,2 @@ fn f\n kept\n-old line\n+new line\ndiff --git a/new file.md b/new file.md\nnew file mode 100644\n--- /dev/null\n+++ b/new file.md\t\n@@ -0,0 +1 @@\n+hello\n";

    fn texts(blocks: &[Block]) -> Vec<&str> {
        blocks.iter().map(|b| &*b.text).collect()
    }

    #[test]
    fn reads_the_overview_and_orders_the_activity() -> Result<(), String> {
        let details = parse_details(VIEW.as_bytes(), "github.com/o/r", 7)?;
        assert_eq!(
            texts(&details.overview),
            [
                "#7 Add primitives",
                "Open · by sam",
                "primitives into main",
                "+2 −1 in 2 files",
                "Changes requested",
                "Labels: ui",
                "Checks: 1 of 3 passed, Tests failed",
                "Build · passed",
                "Tests · failed",
                "Docs · pending",
                "Description",
                "First line",
                "    Second",
            ]
        );
        assert_eq!(
            texts(&details.activity),
            [
                "Inline code comments are not shown.",
                "Sam committed 0123456 Start · 2026-01-02 10:00",
                "kim commented · 2026-01-03 10:00",
                "Looks close",
                "lee approved · 2026-01-04 10:00",
            ]
        );
        assert!(parse_details(VIEW.as_bytes(), "github.com/o/other", 7).is_err());
        assert!(parse_details(VIEW.as_bytes(), "github.com/o/r", 8).is_err());
        assert!(parse_details(b"{}", "github.com/o/r", 7).is_err());
        assert!(parse_details(b"<html>", "github.com/o/r", 7).is_err());
        Ok(())
    }

    #[test]
    fn splits_the_patch_by_file_and_numbers_lines() {
        let patch = parse_patch(DIFF.as_bytes(), false);
        let paths: Vec<_> = patch.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a.rs", "new file.md"]);
        let numbers: Vec<_> = patch.files[0]
            .lines
            .iter()
            .skip(3)
            .map(|l| (l.kind, l.old, l.new))
            .collect();
        assert_eq!(
            numbers,
            [
                (LineKind::Hunk, None, None),
                (LineKind::Context, Some(4), Some(4)),
                (LineKind::Removed, Some(5), None),
                (LineKind::Added, None, Some(5)),
            ]
        );
    }

    #[test]
    fn names_deleted_renamed_binary_and_quoted_files() {
        let patch = parse_patch(
            b"diff --git a/gone b/gone\n--- a/gone\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\ndiff --git a/old b/moved\nrename from old\nrename to moved\ndiff --git a/i.png b/i.png\nBinary files differ\ndiff --git \"a/\\303\\251\" \"b/\\303\\251\"\nold mode 100644\n",
            false,
        );
        let paths: Vec<_> = patch.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["gone", "moved", "i.png", "é"]);
    }

    #[test]
    fn bounds_a_long_patch_and_drops_a_cut_line() {
        let long = format!(
            "diff --git a/a b/a\n@@ -1 +1 @@\n{}",
            "+x\n".repeat(MAX_DIFF_LINES)
        );
        let patch = parse_patch(long.as_bytes(), false);
        assert!(patch.truncated);
        assert_eq!(patch.files[0].lines.len(), MAX_DIFF_LINES);
        let patch = parse_patch(b"diff --git a/a b/a\n@@ -1 +1 @@\n+whole\n+par", true);
        assert!(patch.truncated);
        assert_eq!(patch.files[0].lines.len(), 3);
        assert_eq!(shown(&[b'x'; 2000]).chars().count(), MAX_LINE_CHARS + 1);
    }

    /// A stand-in for `gh` that only answers the two reading commands.
    pub(in super::super) fn fake(script: &'static str) -> Source {
        Arc::new(move || {
            let mut command = Command::new("sh");
            command
                .args(["-c", script, "gh"])
                .env("FIXTURE_VIEW", VIEW)
                .env("FIXTURE_DIFF", DIFF);
            command
        })
    }

    pub(in super::super) const ANSWERS: &str = r#"case "$1 $2 $3" in
        "pr view 7") printf '%s' "$FIXTURE_VIEW" ;;
        "pr diff 7") printf '%s' "$FIXTURE_DIFF" ;;
        *) echo "unexpected: $*" >&2; exit 1 ;;
    esac"#;

    #[test]
    fn loads_through_a_fake_command_and_keeps_failures_apart() -> Result<(), String> {
        let loaded = load(&fake(ANSWERS), Path::new("."), 7, "github.com/o/r");
        assert_eq!(loaded.details?.files.len(), 2);
        assert_eq!(loaded.patch?.files.len(), 2);
        let loaded = load(
            &fake(
                r#"[ "$2" = view ] && { printf '%s' "$FIXTURE_VIEW"; exit 0; }; echo boom >&2; exit 1"#,
            ),
            Path::new("."),
            7,
            "github.com/o/r",
        );
        assert!(loaded.details.is_ok());
        assert_eq!(loaded.patch, Err("gh failed: boom".into()));
        Ok(())
    }

    #[test]
    fn cuts_an_endless_diff() -> Result<(), String> {
        let endless = fake(r#"[ "$2" = diff ] || exit 1; echo 'diff --git a/a b/a'; exec yes"#);
        let patch = load(&endless, Path::new("."), 7, "github.com/o/r").patch?;
        assert!(patch.truncated);
        assert_eq!(patch.files.len(), 1);
        Ok(())
    }
}
