//! A project board of the project's open GitHub issues and pull requests,
//! as listed by the `gh` command, and a review of one pull request. Nothing is
//! written to GitHub. Signing in is left to `gh` itself.
//!
//! Nothing is requested until Refresh or Review is pressed. Results last as
//! long as the view that holds this one.

mod data;
mod fix;
mod identity;
mod review;
mod work;

use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use crownui::prelude::*;
use rexcode_git::Repository;
use serde::Deserialize;

use super::super::App;
use super::super::theme::{self, tone};

/// How long one `gh` command may take.
const TIMEOUT: Duration = Duration::from_secs(15);
/// How often a running request is checked.
const POLL: Duration = Duration::from_millis(30);
const MAX_ITEMS: usize = 50;
const MAX_OUTPUT: u64 = 1024 * 1024;
const MAX_ERROR: u64 = 4 * 1024;
const MAX_TEXT_CHARS: usize = 200;
const MAX_LABELS: usize = 10;
const MAX_REQUESTS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Issues,
    Pulls,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Issues => "issues",
            Kind::Pulls => "pull requests",
        }
    }

    fn arguments(self) -> [String; 8] {
        let (command, fields) = match self {
            Kind::Issues => ("issue", "number,title,author,updatedAt,url,labels"),
            Kind::Pulls => (
                "pr",
                "number,title,author,updatedAt,url,labels,isDraft,headRefName,baseRefName,reviewDecision",
            ),
        };
        // One more than is shown tells whether any were left out.
        let limit = (MAX_ITEMS + 1).to_string();
        [
            command, "list", "--state", "open", "--limit", &limit, "--json", fields,
        ]
        .map(str::to_owned)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    number: u64,
    label: Arc<str>,
    detail: Arc<str>,
    url: Arc<str>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Listing {
    items: Vec<Item>,
    truncated: bool,
}

/// What one refresh found. Either list may fail alone, as when a repository
/// has issues turned off.
struct Fetched {
    repo: Option<Arc<str>>,
    issues: Result<Listing, String>,
    pulls: Result<Listing, String>,
}

/// One of the two lists and what there is to say about it.
#[derive(Clone, Copy)]
struct Column {
    items: Signal<Vec<Item>>,
    note: Signal<String>,
}

#[derive(Clone, Copy)]
struct State {
    issues: Column,
    pulls: Column,
    tab: Signal<Kind>,
    chosen: Signal<Option<u64>>,
    busy: Signal<bool>,
    /// The project to read, and a count so that it can be read again.
    wanted: Signal<(u64, Option<PathBuf>)>,
    fixing: Signal<Option<(u64, PathBuf, Arc<str>)>>,
    repo: Signal<Option<Arc<str>>>,
    reviewing: Signal<Option<(u64, PathBuf, Arc<str>)>>,
}

impl State {
    fn column(self, kind: Kind) -> Column {
        match kind {
            Kind::Issues => self.issues,
            Kind::Pulls => self.pulls,
        }
    }
}

pub(super) fn view(app: App) -> impl View {
    let ui = app.ui;
    component(move |cx| {
        let mut column = || Column {
            items: cx.signal(Vec::new()),
            note: cx.signal("Press Refresh to load from GitHub.".to_owned()),
        };
        let (issues, pulls) = (column(), column());
        let state = State {
            issues,
            pulls,
            tab: cx.signal(Kind::Issues),
            chosen: cx.signal(None),
            busy: cx.signal(false),
            wanted: cx.signal((0, None)),
            fixing: cx.signal(None),
            repo: cx.signal(None),
            reviewing: cx.signal(None),
        };
        let shown = cx.signal(Vec::new());
        cx.effect(move |rt| {
            let items = state.column(state.tab.get(rt)).items.get(rt);
            super::super::set(rt, shown, items);
        });
        let rows = variable_list(shown, item_key, 32.0, move |_, item| {
            item_row(ui.scheme, state, item)
        })
        .flex_1()
        .min_h(0.0);

        let tab = move |kind: Kind, label: &'static str| {
            button(label)
                .bg(bind(move |rt| {
                    let palette = theme::palette(ui.scheme.get(rt));
                    if state.tab.get(rt) == kind {
                        palette.raised
                    } else {
                        palette.window
                    }
                }))
                .on_click(move |cx, _| {
                    state.chosen.set(cx, None);
                    state.tab.set(cx, kind);
                })
        };
        let fix_app = app.clone();
        let refresh = button(bind(move |rt| {
            if state.busy.get(rt) {
                "Loading from GitHub…".to_owned()
            } else {
                "Refresh GitHub".to_owned()
            }
        }))
        .bg(tone(ui.scheme, |p| p.raised))
        .disabled(bind(move |rt| state.busy.get(rt)))
        .on_click(move |cx, _| {
            // Read now, so that it is the project active at this moment.
            let root = app
                .controller
                .borrow()
                .as_ref()
                .map(|c| c.files().root().to_owned());
            request(cx, state, root);
        });

        // Hidden rather than unmounted during a review, to keep its place.
        let board = vstack((
            hstack((
                tab(Kind::Issues, "Issues"),
                tab(Kind::Pulls, "Pull Requests"),
                refresh,
            ))
            .gap(8.0),
            text(bind(move |rt| {
                state
                    .repo
                    .with(rt, |repo| repo.as_deref().unwrap_or_default().to_owned())
            }))
            .text_size(12.0)
            .truncate()
            .hidden(bind(move |rt| state.repo.with(rt, Option::is_none))),
            text(bind(move |rt| state.column(state.tab.get(rt)).note.get(rt)))
                .text_size(12.0)
                .text_color(tone(ui.scheme, |p| p.muted)),
            rows,
            chosen_item(state, shown),
            loader(state),
        ))
        .items_stretch()
        .gap(6.0)
        .flex_1()
        .min_w(0.0)
        .min_h(0.0)
        .overflow_hidden()
        .hidden(bind(move |rt| {
            state.reviewing.with(rt, Option::is_some) || state.fixing.with(rt, Option::is_some)
        }));

        let reviewed = keyed(
            move |rt| state.reviewing.get(rt),
            move |_, target| {
                let Some((number, root, repo)) = target else {
                    return vstack(()).display_none().boxed();
                };
                let target = review::Target {
                    number,
                    root,
                    repo,
                    source: Arc::new(|| Command::new("gh")),
                };
                review::view(ui.scheme, target, move |cx| state.reviewing.set(cx, None)).boxed()
            },
        )
        .flex_col()
        .items_stretch()
        .absolute()
        .inset(0.)
        .min_h(0.0)
        .hidden(bind(move |rt| state.reviewing.with(rt, Option::is_none)));

        let fixing = keyed(
            move |rt| state.fixing.get(rt),
            move |_, selected| {
                let Some((number, root, repo)) = selected else {
                    return vstack(()).display_none().boxed();
                };
                fix::view(fix_app.clone(), state, root, repo, number).boxed()
            },
        )
        .flex_col()
        .items_stretch()
        .absolute()
        .inset(0.)
        .min_h(0.0)
        .hidden(bind(move |rt| state.fixing.with(rt, Option::is_none)));
        vstack((board, reviewed, fixing))
            .items_stretch()
            .flex_1()
            .min_w(0.0)
            .min_h(0.0)
            .overflow_hidden()
    })
}

fn request(cx: &mut Cx, state: State, root: Option<PathBuf>) {
    let Some(root) = root else {
        for column in [state.issues, state.pulls] {
            column.note.set(cx, "No project is open.".to_owned());
        }
        return;
    };
    let (count, previous) = state.wanted.with_untracked(cx, Clone::clone);
    // Another project's list must not pass for this one's.
    if previous.is_some_and(|previous| previous != root) {
        state.chosen.set(cx, None);
        state.reviewing.set(cx, None);
        for column in [state.issues, state.pulls] {
            column.items.set(cx, Vec::new());
        }
    }
    for column in [state.issues, state.pulls] {
        column.note.set(cx, "Loading…".to_owned());
    }
    state.busy.set(cx, true);
    state.wanted.set(cx, (count.wrapping_add(1), Some(root)));
}

fn loader(state: State) -> impl View {
    keyed(
        move |rt| state.wanted.get(rt),
        move |cx, (_, root)| {
            if let Some(root) = root {
                start(cx, state, root);
            }
            vstack(()).display_none()
        },
    )
}

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// Room for one request. Dropping a view cannot stop a `gh` already running,
/// so this bounds how many there are.
struct Permit;

impl Permit {
    fn take() -> Option<Permit> {
        ACTIVE
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < MAX_REQUESTS).then_some(n + 1)
            })
            .ok()
            .map(|_| Permit)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

fn start(cx: &mut Cx, state: State, root: PathBuf) {
    let Some(permit) = Permit::take() else {
        finish(cx, state, failed("Earlier requests are still running."));
        return;
    };
    let (sender, receiver) = mpsc::channel();
    // If the thread cannot start, the dropped sender reports it.
    let _ = thread::Builder::new()
        .name("project-github".into())
        .spawn(move || {
            let fetched = fetch(&root);
            drop(permit);
            let _ = sender.send(fetched);
        });
    poll(cx, state, receiver);
}

fn poll(cx: &mut Cx, state: State, receiver: Receiver<Fetched>) {
    cx.spawn(
        async { tokio::time::sleep(POLL).await },
        move |cx, ()| match receiver.try_recv() {
            Ok(fetched) => finish(cx, state, fetched),
            Err(TryRecvError::Empty) => poll(cx, state, receiver),
            Err(TryRecvError::Disconnected) => finish(cx, state, failed("gh could not be run.")),
        },
    );
}

fn failed(error: &str) -> Fetched {
    Fetched {
        repo: None,
        issues: Err(error.to_owned()),
        pulls: Err(error.to_owned()),
    }
}

fn finish(cx: &mut Cx, state: State, fetched: Fetched) {
    // Switching remotes at the same path invalidates both columns, even when
    // the next fetch fails. Never combine a cached issue with a different PR.
    if state.repo.with_untracked(cx, |old| *old != fetched.repo) {
        state.chosen.set(cx, None);
        state.reviewing.set(cx, None);
        for column in [state.issues, state.pulls] {
            column.items.set(cx, Vec::new());
        }
        state.repo.set(cx, fetched.repo);
    }
    for (kind, result) in [(Kind::Issues, fetched.issues), (Kind::Pulls, fetched.pulls)] {
        let column = state.column(kind);
        let held = column.items.with_untracked(cx, Vec::len);
        let (items, note) = settle(kind, held, result);
        if let Some(items) = items {
            column.items.set(cx, items);
        }
        column.note.set(cx, note);
    }
    state.busy.set(cx, false);
}

/// The new list, if it is to be replaced, and the note to show with it. A
/// failure keeps the `held` items of an earlier refresh.
fn settle(kind: Kind, held: usize, result: Result<Listing, String>) -> (Option<Vec<Item>>, String) {
    match result {
        Ok(listing) => {
            let name = kind.name();
            let note = if listing.truncated {
                format!("Only the first {MAX_ITEMS} open {name} are shown.")
            } else if listing.items.is_empty() {
                format!("No open {name}.")
            } else if listing.items.len() == 1 {
                match kind {
                    Kind::Issues => "1 open issue.".into(),
                    Kind::Pulls => "1 open pull request.".into(),
                }
            } else {
                format!("{} open {name}.", listing.items.len())
            };
            (Some(listing.items), note)
        }
        Err(error) if held > 0 => (None, format!("{error} Showing the last loaded list.")),
        Err(error) => (None, error),
    }
}

fn fetch(root: &Path) -> Fetched {
    // Local, and clearer than what `gh` says outside a repository.
    if Repository::open(root).is_err() {
        return failed("This project is not a Git repository.");
    }
    let repo = match identity::resolve(root) {
        Ok(repo) => repo,
        Err(error) => return failed(&error),
    };
    thread::scope(|scope| {
        let issues = scope.spawn(|| list(root, Kind::Issues, &repo));
        let pulls = list(root, Kind::Pulls, &repo);
        Fetched {
            repo: Some(repo.clone()),
            issues: issues
                .join()
                .unwrap_or_else(|_| Err("gh could not be run.".into())),
            pulls,
        }
    })
}

fn list(root: &Path, kind: Kind, repo: &str) -> Result<Listing, String> {
    let mut command = Command::new("gh");
    command.args(kind.arguments()).args(["--repo", repo]);
    prepare(&mut command, root);
    let listing = parse(kind, &capture(command, TIMEOUT)?)?;
    if listing
        .items
        .iter()
        .any(|item| !identity::matches(repo, &item.url, kind, item.number))
    {
        return Err("GitHub returned an item outside this repository.".into());
    }
    Ok(listing)
}

/// Points `gh` at the project, and keeps it from asking or decorating.
fn prepare(command: &mut Command, root: &Path) {
    command
        .current_dir(root)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NO_COLOR", "1");
    // These would read another repository or add to the output.
    for name in [
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        "GIT_COMMON_DIR",
        "GH_REPO",
        "GH_DEBUG",
        "GH_FORCE_TTY",
        "CLICOLOR_FORCE",
        "GIT_DIR",
        "GIT_WORK_TREE",
    ] {
        command.env_remove(name);
    }
}

/// Runs `command` and returns what it printed, killing it if it takes longer
/// than `timeout` or prints too much.
fn capture(command: Command, timeout: Duration) -> Result<Vec<u8>, String> {
    match capture_start(command, timeout, MAX_OUTPUT)? {
        (bytes, false) => Ok(bytes),
        (_, true) => Err("gh printed too much.".into()),
    }
}

/// Like [`capture`], but returns up to `limit` bytes of longer output and says
/// that it was cut.
fn capture_start(
    mut command: Command,
    timeout: Duration,
    limit: u64,
) -> Result<(Vec<u8>, bool), String> {
    let unreadable = |error: io::Error| format!("gh output could not be read: {error}.");
    // Files rather than pipes, so that a full pipe cannot stall the command
    // and a process it leaves behind cannot stall the reading.
    let mut output = tempfile::tempfile().map_err(unreadable)?;
    let mut errors = tempfile::tempfile().map_err(unreadable)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(unreadable)?)
        .stderr(errors.try_clone().map_err(unreadable)?)
        .spawn()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => {
                "The GitHub CLI (gh) or the project folder was not found.".to_owned()
            }
            _ => format!("gh could not be started: {error}."),
        })?;

    let deadline = Instant::now() + timeout;
    let too_large = |file: &File| file.metadata().is_ok_and(|m| m.len() > limit);
    // `None` once enough has been printed, and the command is to be stopped.
    let status: Result<Option<ExitStatus>, String> = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(Some(status)),
            Ok(None) if too_large(&output) => break Ok(None),
            Ok(None) if too_large(&errors) => break Err("gh printed too much.".into()),
            Ok(None) if Instant::now() >= deadline => {
                break Err("GitHub did not answer in time.".into());
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(error) => break Err(format!("gh could not be waited for: {error}.")),
        }
    };
    if !matches!(status, Ok(Some(_))) {
        // Either may fail only because it has already exited.
        let _ = child.kill();
        let _ = child.wait();
    }

    if let Some(status) = status?
        && !status.success()
    {
        let said = read_start(&mut errors, MAX_ERROR).map_err(unreadable)?;
        return Err(explain(status.code(), &String::from_utf8_lossy(&said)));
    }
    let cut = too_large(&output);
    let bytes = read_start(&mut output, limit).map_err(unreadable)?;
    Ok((bytes, cut))
}

fn read_start(file: &mut File, limit: u64) -> io::Result<Vec<u8>> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Says what a failed `gh` command means.
fn explain(code: Option<i32>, said: &str) -> String {
    let lower = said.to_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|part| lower.contains(part));
    if has(&[
        "error connecting to",
        "could not resolve host",
        "dial tcp",
        "network is unreachable",
        "i/o timeout",
    ]) {
        "GitHub could not be reached. You may be offline.".into()
    } else if code == Some(4) || has(&["gh auth login", "http 401"]) {
        "gh is not signed in. Run `gh auth login` in a terminal.".into()
    } else if has(&["rate limit"]) {
        "GitHub's rate limit was reached. Try again later.".into()
    } else if has(&["no git remotes", "known github host"]) {
        "This project has no GitHub remote.".into()
    } else {
        let line = said.lines().map(str::trim).find(|line| !line.is_empty());
        match line {
            Some(line) => format!("gh failed: {}", clean(line)),
            None => "gh failed without saying why.".into(),
        }
    }
}

/// One line of bounded length, without control characters.
fn clean(text: &str) -> String {
    let mut chars = text.chars();
    let mut shown: String = chars
        .by_ref()
        .take(MAX_TEXT_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if chars.next().is_some() {
        shown.push('…');
    }
    shown
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    number: u64,
    title: String,
    url: String,
    updated_at: String,
    author: Option<Author>,
    #[serde(default)]
    labels: Vec<Label>,
    #[serde(default)]
    is_draft: bool,
    head_ref_name: Option<String>,
    base_ref_name: Option<String>,
    review_decision: Option<String>,
}

#[derive(Deserialize)]
struct Author {
    login: String,
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

fn parse(kind: Kind, bytes: &[u8]) -> Result<Listing, String> {
    let mut found: Vec<Found> = serde_json::from_slice(bytes)
        .map_err(|_| format!("gh returned {} that could not be read.", kind.name()))?;
    let truncated = found.len() > MAX_ITEMS;
    found.truncate(MAX_ITEMS);
    Ok(Listing {
        items: found.into_iter().map(item).collect(),
        truncated,
    })
}

fn item(found: Found) -> Item {
    let number = found.number;
    let title = clean(&found.title);
    let author = found
        .author
        .map_or_else(|| "unknown".to_owned(), |a| clean(&a.login));
    let draft = if found.is_draft { "Draft · " } else { "" };
    let updated: String = found.updated_at.chars().take(10).collect();
    let mut detail = format!(
        "#{number} {title}\nBy {author} · updated {}",
        clean(&updated)
    );
    if let (Some(head), Some(base)) = (&found.head_ref_name, &found.base_ref_name) {
        detail.push_str(&format!("\n{} into {}", clean(head), clean(base)));
    }
    let review = match found.review_decision.as_deref() {
        Some("APPROVED") => Some("Approved"),
        Some("CHANGES_REQUESTED") => Some("Changes requested"),
        Some("REVIEW_REQUIRED") => Some("Review required"),
        _ => None,
    };
    if let Some(review) = review {
        detail.push_str(&format!("\n{review}"));
    }
    if !found.labels.is_empty() {
        let labels: Vec<_> = found
            .labels
            .iter()
            .take(MAX_LABELS)
            .map(|l| clean(&l.name))
            .collect();
        detail.push_str(&format!("\nLabels: {}", labels.join(", ")));
    }
    detail.push_str(&format!("\n{}", clean(&found.url)));
    Item {
        number,
        label: format!("#{number} · {draft}{title}").into(),
        detail: detail.into(),
        url: found.url.into(),
    }
}

fn item_key(item: &Item) -> u64 {
    item.number
}

fn item_row(scheme: Signal<theme::Look>, state: State, item: Signal<Item>) -> impl View {
    vstack(
        button(bind(move |rt| item.with(rt, |i| i.label.to_string())))
            .justify_start()
            .bg(bind(move |rt| {
                let palette = theme::palette(scheme.get(rt));
                let chosen = state.chosen.get(rt);
                let open = item.with(rt, |i| chosen == Some(i.number));
                if open { palette.raised } else { palette.window }
            }))
            .on_click(move |cx, _| {
                let number = item.with_untracked(cx, item_key);
                state.chosen.set(cx, Some(number));
            }),
    )
    .items_stretch()
    .pb(2.0)
}

/// The details of the chosen item, and a way to take its address elsewhere.
fn chosen_item(state: State, shown: Signal<Vec<Item>>) -> impl View {
    keyed(
        move |rt| {
            let chosen = state.chosen.get(rt);
            shown.with(rt, |items| {
                items.iter().find(|i| Some(i.number) == chosen).cloned()
            })
        },
        move |cx, item| {
            let Some(item) = item else {
                return vstack(()).display_none().boxed();
            };
            let kind = state.tab.with_untracked(cx, |tab| *tab);
            let url = item.url.clone();
            let number = item.number;
            // The tab cannot change without clearing the choice.
            let review = if kind == Kind::Pulls {
                button("Review")
                    .self_start()
                    .on_click(move |cx, _| {
                        let root = state.wanted.with_untracked(cx, |w| w.1.clone());
                        if let (Some(root), Some(repo)) = (root, state.repo.get(cx)) {
                            state.reviewing.set(cx, Some((number, root, repo)));
                        }
                    })
                    .boxed()
            } else {
                button("Fix issue")
                    .self_start()
                    .disabled(bind(move |rt| state.busy.get(rt)))
                    .on_click(move |cx, _| {
                        let root = state.wanted.with_untracked(cx, |w| w.1.clone());
                        if let (Some(root), Some(repo)) = (root, state.repo.get(cx)) {
                            state.fixing.set(cx, Some((number, root, repo)));
                        }
                    })
                    .boxed()
            };
            vstack((
                text(item.detail.to_string()).text_size(12.0),
                hstack((
                    review,
                    button("Copy link")
                        .self_start()
                        .on_click(move |cx, _| cx.copy_to_clipboard(url.to_string())),
                ))
                .gap(8.),
            ))
            .items_stretch()
            .gap(6.0)
            .boxed()
        },
    )
    .shrink(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    fn found(number: u64) -> String {
        format!(
            r#"{{"number":{number},"title":"t","url":"https://github.com/o/r/issues/{number}","updatedAt":"2026-01-02T03:04:05Z","author":null}}"#
        )
    }

    #[test]
    fn reads_a_pull_request() -> Result<(), String> {
        let listing = parse(
            Kind::Pulls,
            br#"[{"number":7,"title":"Fix\tit","url":"https://github.com/o/r/pull/7","updatedAt":"2026-01-02T03:04:05Z","author":{"login":"sam"},"labels":[{"name":"bug"}],"isDraft":true,"headRefName":"fix","baseRefName":"main","reviewDecision":"APPROVED"}]"#,
        )?;
        assert!(!listing.truncated);
        assert_eq!(&*listing.items[0].label, "#7 · Draft · Fix it");
        assert_eq!(
            &*listing.items[0].detail,
            "#7 Fix it\nBy sam · updated 2026-01-02\nfix into main\nApproved\nLabels: bug\nhttps://github.com/o/r/pull/7"
        );
        Ok(())
    }

    #[test]
    fn bounds_the_list_and_refuses_other_output() -> Result<(), String> {
        let many: Vec<_> = (0..=MAX_ITEMS as u64).map(found).collect();
        let listing = parse(Kind::Issues, format!("[{}]", many.join(",")).as_bytes())?;
        assert_eq!(listing.items.len(), MAX_ITEMS);
        assert!(listing.truncated);
        assert!(parse(Kind::Issues, b"<html>").is_err());
        assert_eq!(clean(&"x".repeat(999)).chars().count(), MAX_TEXT_CHARS + 1);
        Ok(())
    }

    #[test]
    fn keeps_the_last_list_after_a_failure() {
        let (items, note) = settle(Kind::Issues, 3, Err("Offline.".into()));
        assert!(items.is_none());
        assert_eq!(note, "Offline. Showing the last loaded list.");
        assert_eq!(
            settle(Kind::Issues, 0, Err("Offline.".into())).1,
            "Offline."
        );
        let (items, note) = settle(Kind::Pulls, 3, Ok(Listing::default()));
        assert_eq!(items, Some(Vec::new()));
        assert_eq!(note, "No open pull requests.");
    }

    #[test]
    fn explains_common_failures() {
        assert!(explain(Some(1), "error connecting to api.github.com").contains("offline"));
        assert!(explain(Some(4), "").contains("gh auth login"));
        assert!(explain(Some(1), "no git remotes found").contains("no GitHub remote"));
        assert_eq!(explain(Some(1), "\n boom \nmore"), "gh failed: boom");
    }

    #[test]
    fn captures_output_and_reports_failure() {
        assert_eq!(capture(shell("printf ok"), TIMEOUT), Ok(b"ok".to_vec()));
        assert_eq!(
            capture(shell("echo boom >&2; exit 1"), TIMEOUT),
            Err("gh failed: boom".into())
        );
        assert!(capture(Command::new("/nonexistent/gh"), TIMEOUT).is_err());
    }

    #[test]
    fn stops_a_command_that_is_slow_or_prints_too_much() {
        // `exec`, so that no process outlives the one that is killed.
        assert_eq!(
            capture(shell("exec sleep 30"), Duration::from_millis(100)),
            Err("GitHub did not answer in time.".into())
        );
        assert_eq!(
            capture(shell("exec cat /dev/zero"), TIMEOUT),
            Err("gh printed too much.".into())
        );
    }
}
