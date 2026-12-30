//! The working tree's Git changes and the unified diff of one of them, and
//! its branches. Single files can be staged and unstaged after a confirmation;
//! nothing is discarded, committed or pushed from here.
//!
//! Git runs on a short-lived thread per request. A request lives in the scope
//! of the `keyed` view that made it, so a newer one drops the older result.

mod branches;
mod comments;
mod diff;
mod stage;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Duration;

use crownui::prelude::*;
use rexcode_git::{Change, DiffKind, Entry, EntryKind, Repository};

use super::super::theme::typography::{code_font, code_size, sized};
use super::super::theme::{self, tone};
use super::super::{App, set};

/// How often a running request is checked.
const POLL: Duration = Duration::from_millis(30);
const MAX_PATCH_BYTES: usize = 512 * 1024;
const MAX_LINES: usize = 5_000;
const MAX_LINE_CHARS: usize = 1_000;

/// One side of one changed path.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    /// Which comparison: see [`section`].
    section: u8,
    /// Relative to the repository, as are all paths given to Git.
    path: PathBuf,
    /// Source of a rename or copy.
    original: Option<PathBuf>,
    label: Arc<str>,
}

type Key = (u8, PathBuf);

const STAGED: u8 = 0;
const UNSTAGED: u8 = 1;
const UNTRACKED: u8 = 2;

fn section(section: u8) -> DiffKind {
    match section {
        STAGED => DiffKind::Staged,
        UNSTAGED => DiffKind::Unstaged,
        _ => DiffKind::Untracked,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineKind {
    File,
    Hunk,
    Context,
    Added,
    Removed,
    Note,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    index: usize,
    kind: LineKind,
    old: Option<u32>,
    new: Option<u32>,
    text: Arc<str>,
    /// The code a hunk falls in.
    context: Arc<str>,
}

#[derive(Clone, Copy)]
struct Local {
    /// Bumped to list the changes again.
    listing: Signal<u64>,
    items: Signal<Vec<Item>>,
    list_note: Signal<String>,
    /// The chosen change, and a count so that it can be read again.
    wanted: Signal<(u64, Option<Item>)>,
    lines: Signal<Vec<Line>>,
    diff_note: Signal<String>,
    staging: stage::State,
}

pub(super) fn view(app: App) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let root = app
            .controller
            .borrow()
            .as_ref()
            .map(|c| c.files().root().to_owned())
            .unwrap_or_default();
        let local = Local {
            listing: cx.signal(0),
            items: cx.signal(Vec::new()),
            list_note: cx.signal("Loading…".to_owned()),
            wanted: cx.signal((0, None)),
            lines: cx.signal(Vec::new()),
            diff_note: cx.signal("Select a change to see its diff.".to_owned()),
            staging: stage::State::new(cx),
        };
        let browsing = cx.signal(false);
        // Whether the GitHub board is shown.
        let hosted = cx.signal(false);
        let branches_app = app.clone();
        let branches_root = root.clone();
        let github_app = app.clone();
        vstack((
            hstack((
                button(bind(move |rt| {
                    if browsing.get(rt) {
                        "Hide Branches".to_owned()
                    } else {
                        "Show Branches".to_owned()
                    }
                }))
                .bg(tone(ui.scheme, |p| p.raised))
                .on_click(move |cx, _| {
                    hosted.set(cx, false);
                    browsing.update(cx, |b| *b = !*b);
                }),
                button(bind(move |rt| {
                    if hosted.get(rt) {
                        "Hide GitHub".to_owned()
                    } else {
                        "Show GitHub".to_owned()
                    }
                }))
                .bg(tone(ui.scheme, |p| p.raised))
                .on_click(move |cx, _| {
                    browsing.set(cx, false);
                    hosted.update(cx, |h| *h = !*h);
                }),
            ))
            .gap(8.0),
            vstack((
                // Mounted only while shown, so that refs are not read otherwise.
                keyed(
                    move |rt| browsing.get(rt),
                    move |_, shown| {
                        if shown {
                            branches::view(branches_app.clone(), branches_root.clone()).boxed()
                        } else {
                            vstack(()).display_none().boxed()
                        }
                    },
                )
                .absolute()
                .inset(0.)
                .flex_col()
                .items_stretch()
                .min_h(0.0)
                .hidden(bind(move |rt| !browsing.get(rt))),
                // The board and its loader only exist while requested.
                keyed(
                    move |rt| hosted.get(rt),
                    move |_, active| {
                        if active {
                            super::github::view(github_app.clone()).boxed()
                        } else {
                            vstack(()).display_none().boxed()
                        }
                    },
                )
                .absolute()
                .inset(0.)
                .flex_col()
                .items_stretch()
                .min_h(0.0)
                .hidden(bind(move |rt| !hosted.get(rt))),
                // Kept mounted, so that the open diff survives a look at branches.
                hstack((
                    list(app.clone(), local),
                    diff::view(app, local),
                    list_loader(root.clone(), local),
                    diff_loader(root.clone(), local),
                    stage::loader(root, local),
                ))
                .items_stretch()
                .gap(12.0)
                .flex_1()
                .min_w(0.0)
                .min_h(0.0)
                .overflow_hidden()
                .hidden(bind(move |rt| browsing.get(rt) || hosted.get(rt))),
            ))
            .flex_1()
            .min_h(0.)
            .min_w(0.)
            .items_stretch(),
        ))
        .items_stretch()
        .gap(8.0)
        .flex_1()
        .min_w(0.0)
        .min_h(0.0)
        .overflow_hidden()
        .text_color(tone(ui.scheme, |p| p.text))
    })
}

/// Runs `work` off the UI thread and hands `done` its result, unless the
/// calling scope is disposed first. `None` means the work could not finish.
fn background<T: Send + 'static>(
    cx: &mut Cx,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&mut Cx, Option<T>) + 'static,
) {
    // Dropping a view cannot cancel a subprocess already in flight.
    // Keep repeated refreshes from spawning unbounded workers.
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    struct Permit;
    impl Drop for Permit {
        fn drop(&mut self) {
            ACTIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }
    if ACTIVE
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < 4).then_some(n + 1)
        })
        .is_err()
    {
        done(cx, None);
        return;
    }
    let permit = Permit;
    let (sender, receiver) = mpsc::channel();
    // If the thread cannot start, the dropped sender reports it.
    let _ = thread::Builder::new()
        .name("project-changes".into())
        .spawn(move || {
            let value = work();
            drop(permit);
            let _ = sender.send(value);
        });
    poll(cx, receiver, done);
}

fn poll<T: 'static>(
    cx: &mut Cx,
    receiver: Receiver<T>,
    done: impl FnOnce(&mut Cx, Option<T>) + 'static,
) {
    cx.spawn(
        async { tokio::time::sleep(POLL).await },
        move |cx, ()| match receiver.try_recv() {
            Ok(value) => done(cx, Some(value)),
            Err(TryRecvError::Empty) => poll(cx, receiver, done),
            Err(TryRecvError::Disconnected) => done(cx, None),
        },
    );
}

fn stopped<T>(result: Option<Result<T, String>>) -> Result<T, String> {
    result.unwrap_or_else(|| Err("Git could not be run.".into()))
}

fn list_loader(root: PathBuf, local: Local) -> impl View {
    keyed(
        move |rt| local.listing.get(rt),
        move |cx, _| {
            let root = root.clone();
            background(
                cx,
                move || changes(&root),
                move |cx, result| listed(cx, local, stopped(result)),
            );
            vstack(()).display_none()
        },
    )
}

fn listed(cx: &mut Cx, local: Local, result: Result<Vec<Item>, String>) {
    let (items, note) = match result {
        Ok(items) if items.is_empty() => (items, "No changes.".to_owned()),
        Ok(items) => (items, String::new()),
        Err(error) => (Vec::new(), error),
    };
    // The open diff may be out of date, or its change gone.
    let (count, open) = local.wanted.with_untracked(cx, Clone::clone);
    if let Some(open) = open {
        let same = items
            .iter()
            .find(|i| i.section == open.section && i.path == open.path)
            .cloned();
        request(cx, local, count, same);
    }
    local.items.set(cx, items);
    local.list_note.set(cx, note);
}

fn request(cx: &mut Cx, local: Local, count: u64, item: Option<Item>) {
    let note = if item.is_some() {
        "Loading diff…"
    } else {
        "Select a change to see its diff."
    };
    // A confirmation is only good for the diff it was asked over.
    set(cx, local.staging.pending, None);
    local.lines.set(cx, Vec::new());
    local.diff_note.set(cx, note.to_owned());
    local.wanted.set(cx, (count.wrapping_add(1), item));
}

fn diff_loader(root: PathBuf, local: Local) -> impl View {
    keyed(
        move |rt| local.wanted.get(rt),
        move |cx, (_, item)| {
            if let Some(item) = item {
                let root = root.clone();
                background(
                    cx,
                    move || patch(&root, &item),
                    move |cx, result| match stopped(result) {
                        Ok((lines, note)) => {
                            local.lines.set(cx, lines);
                            local.diff_note.set(cx, note);
                        }
                        Err(error) => local.diff_note.set(cx, error),
                    },
                );
            }
            vstack(()).display_none()
        },
    )
}

/// The changes below `root`, staged ones first.
fn changes(root: &Path) -> Result<Vec<Item>, String> {
    let (repository, prefix) = project(root)?;
    let status = repository.entries().map_err(|error| error.to_string())?;
    Ok(items(&status, &prefix))
}

/// The repository holding `root`, and where in its working tree `root` is.
fn project(root: &Path) -> Result<(Repository, PathBuf), String> {
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    let repository = Repository::open(&root).map_err(|error| error.to_string())?;
    let top = repository
        .root()
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let prefix = root
        .strip_prefix(&top)
        .map_err(|_| "The project is outside the working tree.".to_owned())?
        .to_owned();
    Ok((repository, prefix))
}

fn items(entries: &[Entry], prefix: &Path) -> Vec<Item> {
    let mut items = Vec::new();
    for entry in entries {
        let source = entry.original_path.as_ref();
        let inside = source.filter(|p| p.starts_with(prefix));
        let Ok(shown) = entry.path.strip_prefix(prefix) else {
            if let Some(old) = inside {
                for (section, state, label) in [
                    (STAGED, entry.staged, "staged deleted"),
                    (UNSTAGED, entry.unstaged, "deleted"),
                ] {
                    if state == Some(Change::Renamed) {
                        let relative = old.strip_prefix(prefix).unwrap_or(old);
                        items.push(Item {
                            section,
                            path: old.clone(),
                            original: None,
                            label: format!("{} · {label}", relative.display()).into(),
                        });
                    }
                }
            }
            continue;
        };
        let mut add = |section: u8, state: &str| {
            let mut label = shown.to_string_lossy().into_owned();
            if let Some(original) = inside {
                let original = original.strip_prefix(prefix).unwrap_or(original);
                label = format!("{label} (from {})", original.display());
            }
            items.push(Item {
                section,
                path: entry.path.clone(),
                original: inside.cloned(),
                label: format!("{label} · {state}").into(),
            });
        };
        if entry.kind == EntryKind::Untracked {
            add(UNTRACKED, "untracked");
            continue;
        }
        let local = |change| {
            if source.is_some()
                && inside.is_none()
                && matches!(change, Change::Renamed | Change::Copied)
            {
                Change::Added
            } else {
                change
            }
        };
        if let Some(change) = entry.staged.map(local) {
            add(STAGED, &format!("staged {}", describe(change)));
        }
        if let Some(change) = entry.unstaged.map(local) {
            add(UNSTAGED, describe(change));
        }
    }
    // Stable, so Git's path order remains within each section.
    items.sort_by_key(|item| item.section);
    items
}

fn describe(change: Change) -> &'static str {
    match change {
        Change::Added => "added",
        Change::Modified => "modified",
        Change::Deleted => "deleted",
        Change::Renamed => "renamed",
        Change::Copied => "copied",
        Change::TypeChanged => "type changed",
        Change::Unmerged => "conflict",
    }
}

/// The lines of one diff and anything to say about them.
fn patch(root: &Path, item: &Item) -> Result<(Vec<Line>, String), String> {
    let repository = Repository::open(root).map_err(|error| error.to_string())?;
    // Both names, or Git shows a rename as an addition.
    let paths: Vec<PathBuf> = item.original.iter().chain([&item.path]).cloned().collect();
    let bytes = repository
        .diff_prefix(section(item.section), &paths, MAX_PATCH_BYTES + 1)
        .map_err(|error| error.to_string())?;
    let (mut lines, truncated) = parse(&bytes);
    // Start at the first hunk for a single ordinary file. Retain metadata for
    // renames, mode changes, binary files and patches with multiple paths.
    if item.original.is_none()
        && let Some(header) = lines.iter().position(|l| l.kind == LineKind::Hunk)
    {
        let prefix = &lines[..header];
        if !prefix.iter().any(|l| l.text.starts_with("old mode "))
            && lines
                .iter()
                .filter(|l| l.text.starts_with("diff --"))
                .count()
                == 1
        {
            lines.drain(..header);
        }
    }
    let note = if truncated {
        "Only the start of this diff is shown."
    } else if lines.is_empty() {
        "No textual changes to show."
    } else {
        ""
    };
    Ok((lines, note.to_owned()))
}

/// Splits a patch into display lines. Also returns whether any were left out.
fn parse(patch: &[u8]) -> (Vec<Line>, bool) {
    let mut truncated = patch.len() > MAX_PATCH_BYTES;
    let mut patch = &patch[..patch.len().min(MAX_PATCH_BYTES)];
    if truncated {
        // Not part of a line.
        let end = patch.iter().rposition(|b| *b == b'\n');
        patch = &patch[..end.map_or(patch.len(), |end| end + 1)];
    }
    let patch = patch.strip_suffix(b"\n").unwrap_or(patch);

    let mut lines = Vec::new();
    if patch.is_empty() {
        return (lines, truncated);
    }
    let empty: Arc<str> = Arc::from("");
    // Prefix columns of the current hunk: zero in a file header, two or more
    // in a combined (conflict) diff, which has no single old line number.
    let mut columns = 0;
    let (mut old, mut new) = (0_u32, 0_u32);
    for raw in patch.split(|b| *b == b'\n') {
        if lines.len() == MAX_LINES {
            truncated = true;
            break;
        }
        let mut context = empty.clone();
        let (mut before, mut after) = (None, None);
        let mut shown = raw.strip_suffix(b"\r").unwrap_or(raw);
        let kind = if raw.starts_with(b"diff ") {
            columns = 0;
            LineKind::File
        } else if raw.starts_with(b"@@") {
            let ats = raw.iter().take_while(|b| **b == b'@').count();
            columns = ats - 1;
            // `@@ ranges @@ context`
            let close = shown[ats..]
                .windows(ats)
                .position(|part| part.iter().all(|b| *b == b'@'));
            if let Some(close) = close {
                let (ranges, rest) = shown.split_at(ats + close + ats);
                context = display(rest.trim_ascii_start()).into();
                shown = ranges;
            }
            if columns == 1 {
                let mut starts = shown.split(|b| *b == b' ').skip(1).map(start);
                old = starts.next().unwrap_or_default();
                new = starts.next().unwrap_or_default();
            }
            LineKind::Hunk
        } else if columns == 0 {
            LineKind::File
        } else if raw.starts_with(b"\\") {
            LineKind::Note
        } else {
            let prefix = &raw[..raw.len().min(columns)];
            let kind = if prefix.contains(&b'+') {
                LineKind::Added
            } else if prefix.contains(&b'-') {
                LineKind::Removed
            } else {
                LineKind::Context
            };
            if columns == 1 {
                if kind != LineKind::Added {
                    before = Some(old);
                    old = old.saturating_add(1);
                }
                if kind != LineKind::Removed {
                    after = Some(new);
                    new = new.saturating_add(1);
                }
            }
            kind
        };
        lines.push(Line {
            index: lines.len(),
            kind,
            old: before,
            new: after,
            text: display(shown).into(),
            context,
        });
    }
    (lines, truncated)
}

/// The first number of a range such as `-10,4`.
fn start(range: &[u8]) -> u32 {
    range
        .iter()
        .skip(1)
        .take_while(|b| b.is_ascii_digit())
        .fold(0, |n: u32, b| {
            n.saturating_mul(10).saturating_add(u32::from(b - b'0'))
        })
}

/// Tabs expanded, and very long lines cut so that layout stays quick.
fn display(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut chars = text.chars();
    let mut shown = String::with_capacity(text.len().min(MAX_LINE_CHARS));
    for c in chars.by_ref().take(MAX_LINE_CHARS) {
        if c == '\t' {
            shown.push_str("    ");
        } else {
            shown.push(c);
        }
    }
    if chars.next().is_some() {
        shown.push('…');
    }
    shown
}

fn item_key(item: &Item) -> Key {
    (item.section, item.path.clone())
}

fn list(app: App, local: Local) -> impl View {
    let ui = app.ui;
    let rows = variable_list(local.items, item_key, 32.0, move |_, item| {
        item_row(ui.scheme, local, item)
    })
    .flex_1()
    .min_h(0.0);
    vstack((
        button("Refresh changes")
            .bg(tone(ui.scheme, |p| p.raised))
            .on_click(move |cx, _| {
                set(cx, local.list_note, "Loading…".to_owned());
                local
                    .listing
                    .update(cx, |count| *count = count.wrapping_add(1));
            }),
        text(bind(move |rt| local.list_note.get(rt)))
            .text_size(sized(12.0))
            .text_color(tone(ui.scheme, |p| p.muted)),
        stage::view(ui.scheme, local),
        rows,
    ))
    .items_stretch()
    .gap(6.0)
    .basis(240.0)
    .shrink(1.0)
    .min_w(0.0)
    .min_h(0.0)
    .overflow_hidden()
}

fn item_row(scheme: Signal<crate::ui::theme::Look>, local: Local, item: Signal<Item>) -> impl View {
    vstack(
        button(bind(move |rt| item.with(rt, |i| i.label.to_string())))
            .justify_start()
            .bg(bind(move |rt| {
                let palette = theme::palette(scheme.get(rt));
                let key = item.with(rt, item_key);
                let open = local.wanted.with(rt, |(_, open)| {
                    open.as_ref()
                        .is_some_and(|o| o.section == key.0 && o.path == key.1)
                });
                if open { palette.raised } else { palette.window }
            }))
            .on_click(move |cx, _| {
                let chosen = item.with_untracked(cx, Clone::clone);
                let count = local.wanted.with_untracked(cx, |w| w.0);
                request(cx, local, count, Some(chosen));
            }),
    )
    .items_stretch()
    .pb(2.0)
}

fn line_index(line: &Line) -> usize {
    line.index
}

fn line_color(look: theme::Look, kind: LineKind) -> Color {
    let dark = look.scheme == ColorScheme::Dark;
    let palette = theme::palette(look);
    match kind {
        LineKind::Added if dark => rgb(0x1d3326),
        LineKind::Added => rgb(0xe3f5e6),
        LineKind::Removed if dark => rgb(0x3d2226),
        LineKind::Removed => rgb(0xfce6e6),
        LineKind::File | LineKind::Hunk => palette.raised,
        LineKind::Context | LineKind::Note => palette.surface,
    }
}

fn line_row(scheme: Signal<crate::ui::theme::Look>, line: Signal<Line>) -> impl View {
    let number = |n: Option<u32>| n.map_or_else(String::new, |n| n.to_string());
    hstack((
        text(bind(move |rt| {
            line.with(rt, |l| format!("{:>5} {:>5}", number(l.old), number(l.new)))
        }))
        .modifier(code_font())
        .text_size(code_size())
        .text_color(tone(scheme, |p| p.muted))
        .shrink(0.0),
        text(bind(move |rt| line.with(rt, |l| l.text.to_string())))
            .modifier(code_font())
            .text_size(code_size())
            .min_w(0.0),
        text(bind(move |rt| line.with(rt, |l| l.context.to_string())))
            .modifier(code_font())
            .text_size(code_size())
            .text_color(tone(scheme, |p| p.muted))
            .min_w(0.0),
    ))
    .gap(8.0)
    .px(6.0)
    .bg(bind(move |rt| {
        line_color(scheme.get(rt), line.with(rt, |l| l.kind))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Numbered<'a> = (LineKind, Option<u32>, Option<u32>, &'a str);

    fn numbered(lines: &[Line]) -> Vec<Numbered<'_>> {
        lines
            .iter()
            .map(|l| (l.kind, l.old, l.new, &*l.text))
            .collect()
    }

    #[test]
    fn numbers_hunk_lines_and_separates_the_context() {
        use LineKind::*;
        let (lines, truncated) = parse(
            b"diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -10,2 +10,2 @@ impl Lanes {\n \tkept\n--- gone\n+++ new\r\n\\ No newline at end of file\n",
        );
        assert!(!truncated);
        assert_eq!(
            numbered(&lines),
            [
                (File, None, None, "diff --git a/a b/a"),
                (File, None, None, "--- a/a"),
                (File, None, None, "+++ b/a"),
                (Hunk, None, None, "@@ -10,2 +10,2 @@"),
                (Context, Some(10), Some(10), "     kept"),
                (Removed, Some(11), None, "--- gone"),
                (Added, None, Some(11), "+++ new"),
                (Note, None, None, "\\ No newline at end of file"),
            ]
        );
        assert_eq!(&*lines[3].context, "impl Lanes {");
    }

    #[test]
    fn reads_combined_diffs_without_line_numbers() {
        use LineKind::*;
        let (lines, _) =
            parse(b"diff --cc a\n@@@ -1,1 -1,1 +1,3 @@@\n++<<<<<<< HEAD\n +ours\n- gone\n  both\n");
        let kinds: Vec<_> = lines.iter().map(|l| (l.kind, l.old, l.new)).collect();
        assert_eq!(
            kinds,
            [File, Hunk, Added, Added, Removed, Context].map(|k| (k, None, None))
        );
        assert_eq!(&*lines[1].text, "@@@ -1,1 -1,1 +1,3 @@@");
    }

    #[test]
    fn bounds_long_diffs_and_lines() {
        let (lines, truncated) = parse(&b"x\n".repeat(MAX_LINES + 1));
        assert!(truncated);
        assert_eq!(lines.len(), MAX_LINES);
        let (lines, truncated) = parse(&vec![b'x'; MAX_PATCH_BYTES + 1]);
        assert!(truncated);
        assert_eq!(lines[0].text.chars().count(), MAX_LINE_CHARS + 1);
        assert_eq!(parse(b""), (Vec::new(), false));
    }

    #[test]
    fn lists_both_sides_of_the_project_staged_first() {
        let entry = |path: &str, kind, staged, unstaged| Entry {
            path: path.into(),
            original_path: None,
            kind,
            staged,
            unstaged,
        };
        let mut moved = entry("other/a", EntryKind::Tracked, Some(Change::Renamed), None);
        moved.original_path = Some("app/a".into());
        let moved = [moved];
        let outgoing = items(&moved, Path::new("app"));
        assert_eq!(&*outgoing[0].label, "a · staged deleted");
        assert_eq!(outgoing[0].path, Path::new("app/a"));
        let incoming = items(&moved, Path::new("other"));
        assert_eq!(&*incoming[0].label, "a · staged added");
        assert!(incoming[0].original.is_none());
        let modified = Some(Change::Modified);
        let found = items(
            &[
                entry("app/a", EntryKind::Tracked, modified, modified),
                entry("app/new", EntryKind::Untracked, None, None),
                entry("app/z", EntryKind::Tracked, Some(Change::Added), None),
                entry("elsewhere", EntryKind::Tracked, modified, None),
            ],
            Path::new("app"),
        );
        let labels: Vec<_> = found.iter().map(|i| &*i.label).collect();
        assert_eq!(
            labels,
            [
                "a · staged modified",
                "z · staged added",
                "a · modified",
                "new · untracked",
            ]
        );
        assert_eq!(found[0].path, Path::new("app/a"));
    }
}
