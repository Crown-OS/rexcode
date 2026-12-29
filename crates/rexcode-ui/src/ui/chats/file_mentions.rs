//! `@` completion of project files in the main chat's draft.
//!
//! Only names are listed, through [`Workspace::list`], so no file is ever
//! opened. Choosing one writes a Markdown link to its project-relative path.
//!
//! The text area does not say where its caret is, so it is taken to be at the
//! end of the latest edit. Moving the caret without editing closes the list.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crownui::ext::{Key, Keybind, Modifiers, NamedKey};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;
use rexcode_workspace::{EntryKind, Workspace};

use super::super::App;
use super::super::theme::tone;
use super::super::theme::typography::sized;
use super::commands::reveal;

/// Matches in view at once. The arrows scroll to the others.
const SHOWN: usize = 8;
/// The best matches kept. Typing more reaches the others.
const LISTED: usize = 50;
/// The bounds of one scan of the project.
const MAX_FILES: usize = 5_000;
const MAX_DIRECTORIES: usize = 1_000;
const MAX_DEPTH: usize = 12;
const SCAN_TIME: Duration = Duration::from_secs(2);
/// A longer word after `@` is not a file name being typed.
const MAX_QUERY: usize = 256;
/// How often a running scan is checked on.
const POLL: Duration = Duration::from_millis(30);

/// Where the list of each chat's draft was put away, as the byte offset of its
/// `@`. It outlives the composer, which is rebuilt for every chat.
#[derive(Clone, Default)]
pub(in crate::ui) struct Memory(Rc<RefCell<HashMap<ConversationId, usize>>>);

impl Memory {
    fn get(&self, id: ConversationId) -> Option<usize> {
        self.0.borrow().get(&id).copied()
    }

    fn set(&self, id: ConversationId, start: Option<usize>) {
        let mut dismissed = self.0.borrow_mut();
        match start {
            Some(start) => dismissed.insert(id, start),
            None => dismissed.remove(&id),
        };
    }
}

/// The bytes one edit replaced: `start..old_end` became `start..new_end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Change {
    start: usize,
    old_end: usize,
    new_end: usize,
}

fn change(old: &str, new: &str) -> Change {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let mut start = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    while !new.is_char_boundary(start) {
        start -= 1;
    }
    let mut suffix = a[start..]
        .iter()
        .rev()
        .zip(b[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    Change {
        start,
        old_end: old.len() - suffix,
        new_end: new.len() - suffix,
    }
}

/// Where a dismissed `@` is after `change`, unless the edit removed it.
fn moved(dismissed: usize, change: Change, new: &str) -> Option<usize> {
    let at = if dismissed < change.start {
        dismissed
    } else if dismissed >= change.old_end {
        dismissed - change.old_end + change.new_end
    } else {
        return None;
    };
    (new.as_bytes().get(at) == Some(&b'@')).then_some(at)
}

/// The word around the caret. Filter by the typed prefix and replace the full token.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Token {
    start: usize,
    end: usize,
    query: String,
}

fn token(draft: &str, caret: usize) -> Option<Token> {
    let before = draft.get(..caret)?;
    let start = before
        .char_indices()
        .rev()
        .take_while(|(at, c)| !c.is_whitespace() && caret - at <= MAX_QUERY)
        .last()?
        .0;
    // A word too long to be scanned whole is not one that starts here.
    if before[..start]
        .chars()
        .next_back()
        .is_some_and(|c| !c.is_whitespace())
    {
        return None;
    }
    let query = before[start..].strip_prefix('@')?;
    let rest = &draft[caret..];
    let end = caret + rest.find(char::is_whitespace).unwrap_or(rest.len());
    if end - start > MAX_QUERY {
        return None;
    }
    let fences = before[..start]
        .lines()
        .filter(|line| line.trim_start().starts_with("```"))
        .count();
    (fences % 2 == 0).then(|| Token {
        start,
        end,
        query: query.to_owned(),
    })
}

/// Escapes all but letters, digits and a few marks, so that no name can end a
/// link early, look like a URL scheme or hide characters.
fn encode(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_alphanumeric() || "/._-".contains(c) {
            encoded.push(c);
        } else {
            for byte in c.encode_utf8(&mut [0; 4]).bytes() {
                // Writing to a string cannot fail.
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
    }
    encoded
}

pub(in crate::ui) fn link(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut label = String::with_capacity(name.len());
    for c in name.chars() {
        if "\\[]`*_<>".contains(c) {
            label.push('\\');
        }
        label.push(c);
    }
    format!("[@{label}]({})", encode(path))
}

/// `draft` with `token` replaced by a link to `path`.
fn complete(draft: &str, token: &Token, path: &str) -> String {
    let (before, after) = (&draft[..token.start], &draft[token.end..]);
    let space = if after.starts_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    format!("{before}{}{space}{after}", link(path))
}

#[derive(Debug, PartialEq, Eq)]
struct Candidate {
    path: String,
    folded: String,
}

#[derive(Debug, Default)]
pub(in crate::ui) struct Files {
    list: Vec<Candidate>,
    /// Set when a bound or an error left something out.
    partial: bool,
}

/// Lists the project breadth first, so that a bound keeps the shallow files.
/// Links, build trees and names with control characters are left out.
fn scan(root: &Path, hide_dotfiles: bool) -> Files {
    let mut files = Files::default();
    let Ok(workspace) = Workspace::open(root) else {
        files.partial = true;
        return files;
    };
    let deadline = Instant::now() + SCAN_TIME;
    let mut pending = VecDeque::from([(String::new(), 0)]);
    let mut listed = 0;
    while let Some((directory, depth)) = pending.pop_front() {
        if listed == MAX_DIRECTORIES || Instant::now() >= deadline {
            files.partial = true;
            break;
        }
        listed += 1;
        let Ok(listing) = workspace.list(&directory) else {
            files.partial = true;
            continue;
        };
        files.partial |= listing.truncated || listing.skipped > 0;
        for entry in listing.entries {
            let name = entry.path.rsplit('/').next().unwrap_or_default();
            if name.chars().any(char::is_control) || (hide_dotfiles && name.starts_with('.')) {
                continue;
            }
            match entry.kind {
                EntryKind::File if files.list.len() < MAX_FILES => {
                    files.list.push(Candidate {
                        folded: entry.path.to_lowercase(),
                        path: entry.path,
                    });
                }
                EntryKind::File => files.partial = true,
                EntryKind::Directory if matches!(name, "target" | "node_modules") => {}
                EntryKind::Directory if depth < MAX_DEPTH => {
                    pending.push_back((entry.path, depth + 1));
                }
                EntryKind::Directory => files.partial = true,
                EntryKind::Symlink | EntryKind::Other => {}
            }
        }
    }
    files
}

/// The best paths for `query`: by the start of the name, then anywhere in the
/// name, then anywhere in the path, shorter paths first.
fn matches(files: &Files, query: &str) -> Vec<String> {
    files
        .ranked(&query.to_lowercase(), LISTED)
        .1
        .into_iter()
        .map(str::to_owned)
        .collect()
}

impl Files {
    pub(in crate::ui) fn partial(&self) -> bool {
        self.partial
    }

    /// Return the full count and at most `limit` paths. Callers supply a
    /// lowercase needle and only materialize the rows they will display.
    pub(in crate::ui) fn ranked(&self, query: &str, limit: usize) -> (usize, Vec<&str>) {
        let hits = self.list.iter().filter_map(|file| {
            let name = file.folded.rsplit('/').next()?;
            let rank = if name.starts_with(query) {
                0
            } else if name.contains(query) {
                1
            } else if file.folded.contains(query) {
                2
            } else {
                return None;
            };
            Some((rank, file.path.len(), &file.path))
        });
        if limit == 0 {
            return (hits.count(), Vec::new());
        }
        let mut found: Vec<_> = hits.collect();
        let count = found.len();
        if count > limit {
            found.select_nth_unstable(limit);
            found.truncate(limit);
        }
        found.sort_unstable();
        (
            count,
            found
                .into_iter()
                .map(|(_, _, path)| path.as_str())
                .collect(),
        )
    }
}

/// The state of one composer's completion.
#[derive(Clone, Copy)]
pub(in crate::ui) struct Completion {
    /// None for the workspace draft before a conversation exists.
    id: Option<ConversationId>,
    draft: Signal<String>,
    /// Whether the draft has the keyboard.
    focused: Signal<bool>,
    /// Unknown after anything that moves the caret without editing.
    caret: Signal<Option<usize>>,
    dismissed: Signal<Option<usize>>,
    token: Memo<Option<Token>>,
    /// `None` while scanning.
    files: Signal<Option<Rc<Files>>>,
    /// Changes to build the text area again, which puts its caret at the end.
    pub(in crate::ui) generation: Signal<u64>,
}

impl Completion {
    pub(super) fn new(cx: &mut Cx, app: &App, id: ConversationId) -> Self {
        Self::for_draft(cx, app, Some(id), app.ui.draft)
    }

    pub(in crate::ui) fn first(cx: &mut Cx, app: &App) -> Self {
        Self::for_draft(cx, app, None, app.ui.first_prompt)
    }

    fn for_draft(
        cx: &mut Cx,
        app: &App,
        id: Option<ConversationId>,
        draft: Signal<String>,
    ) -> Self {
        let memory = app.mentions.clone();
        let mut last = draft.with_untracked(cx, String::clone);
        let kept = id
            .and_then(|id| memory.get(id))
            .filter(|&at| last.as_bytes().get(at) == Some(&b'@'));
        let caret = cx.signal(None);
        let dismissed = cx.signal(kept);

        let controller = Rc::clone(&app.controller);
        cx.effect(move |rt| {
            let next = draft.with(rt, |draft| (*draft != last).then(|| draft.clone()));
            let Some(next) = next else { return };
            // Another chat's draft arrives before this composer is removed.
            let ours = controller.try_borrow().is_ok_and(|controller| {
                controller
                    .as_ref()
                    .is_some_and(|c| c.model().selected() == id)
            });
            if !ours {
                return;
            }
            let edit = change(&last, &next);
            last = next;
            let kept = dismissed
                .with_untracked(rt, |at| *at)
                .and_then(|at| moved(at, edit, &last));
            if let Some(id) = id {
                memory.set(id, kept);
            }
            dismissed.set(rt, kept);
            caret.set(rt, Some(edit.new_end));
        });

        let token = cx.memo(move |rt| {
            let at = caret.get(rt)?;
            draft.with(rt, |draft| token(draft, at))
        });
        Self {
            id,
            draft,
            focused: cx.signal(false),
            caret,
            dismissed,
            token,
            files: cx.signal(None),
            generation: cx.signal(0),
        }
    }

    /// Follows the focus and caret of a text area showing the draft.
    pub(in crate::ui) fn watch<K: crownui::ext::Kind>(self, field: Element<K>) -> Element<K> {
        field
            .on_focus(move |cx, _| self.focused.set(cx, true))
            .on_blur(move |cx, _| self.focused.set(cx, false))
            .on_key_down(move |cx, event| {
                if matches!(
                    event.key,
                    Key::Named(
                        NamedKey::ArrowLeft
                            | NamedKey::ArrowRight
                            | NamedKey::ArrowUp
                            | NamedKey::ArrowDown
                            | NamedKey::Home
                            | NamedKey::End
                            | NamedKey::PageUp
                            | NamedKey::PageDown
                    )
                ) {
                    self.caret.set(cx, None);
                }
            })
    }

    /// Whether the watched text area has the keyboard.
    pub(super) fn focused(self) -> Signal<bool> {
        self.focused
    }

    /// Call when a press in the text may have moved the caret.
    pub(in crate::ui) fn clicked(self, cx: &mut Cx) {
        self.caret.set(cx, None);
    }

    /// The `@` whose list is open.
    fn open(self, rt: &mut Runtime) -> Option<usize> {
        let start = self
            .token
            .with(rt, |token| token.as_ref().map(|t| t.start))?;
        (self.focused.get(rt) && self.dismissed.get(rt) != Some(start)).then_some(start)
    }
}

/// The scan a composer is waiting for. There is at most one.
type Scan = Rc<RefCell<Option<Receiver<Files>>>>;

/// Launch one bounded scan under the palette's project-keyed owner. Its
/// polling task goes away with that owner if the project changes.
pub(in crate::ui) fn index_project(cx: &mut Cx, app: &App, files: Signal<Option<Rc<Files>>>) {
    load(cx, app, Scan::default(), files);
}

/// Scans off the UI thread, then hands the result to `files`. A scan still
/// running from when the list was last open is waited for instead.
fn load(cx: &mut Cx, app: &App, running: Scan, files: Signal<Option<Rc<Files>>>) {
    let unfinished = running
        .borrow()
        .as_ref()
        .is_some_and(|scan| matches!(scan.try_recv(), Err(TryRecvError::Empty)));
    if !unfinished {
        let project = app.controller.try_borrow().ok().and_then(|controller| {
            let shown = controller.as_ref()?.files();
            Some((shown.root().to_owned(), shown.hide_dotfiles()))
        });
        let Some((root, hide)) = project else { return };
        let (sender, receiver) = mpsc::channel();
        // Dropping the sender on failure ends the wait with a partial result.
        let _ = std::thread::Builder::new()
            .name("mention-files".into())
            .spawn(move || {
                let _ = sender.send(scan(&root, hide));
            });
        *running.borrow_mut() = Some(receiver);
    }
    wait(cx, running, files);
}

fn wait(cx: &mut Cx, running: Scan, files: Signal<Option<Rc<Files>>>) {
    cx.spawn(async { tokio::time::sleep(POLL).await }, move |cx, ()| {
        let received = running.borrow().as_ref().map(Receiver::try_recv);
        let found = match received {
            Some(Ok(found)) => found,
            Some(Err(TryRecvError::Empty)) => return wait(cx, running, files),
            Some(Err(TryRecvError::Disconnected)) | None => Files {
                list: Vec::new(),
                partial: true,
            },
        };
        running.borrow_mut().take();
        files.set(cx, Some(Rc::new(found)));
    });
}

fn key(named: NamedKey) -> Keybind {
    Keybind {
        key: Key::Named(named),
        modifiers: Modifiers::NONE,
    }
}

/// A button of the list. A press leaves the keyboard with the draft.
fn choice(app: &App, label: String) -> Element<impl crownui::ext::Kind + use<>> {
    button(label)
        .text_size(sized(12.0))
        .bg(tone(app.ui.scheme, |p| p.surface))
        .on_pointer_down(|_, event| event.prevent_default())
}

/// Puts `path` in place of the word being typed.
fn accept(cx: &mut Cx, app: &App, completion: Completion, path: &str) {
    let Some(token) = completion.token.with(cx, Clone::clone) else {
        return;
    };
    let draft = completion.draft.get(cx);
    if !draft
        .get(token.start..token.end)
        .and_then(|s| s.strip_prefix('@'))
        .is_some_and(|s| s.starts_with(&token.query) && !s.contains(char::is_whitespace))
    {
        return;
    }
    let next = complete(&draft, &token, path);
    if let Some(id) = completion.id {
        app.act(cx, |controller| {
            if controller.model().selected() == Some(id) {
                controller.set_draft(next);
            }
        });
    } else {
        completion.draft.set(cx, next);
    }
    completion.generation.update(cx, |g| *g = g.wrapping_add(1));
}

/// The list itself. While it is open, its shortcuts come before the text area's
/// own keys.
pub(in crate::ui) fn menu(app: App, completion: Completion) -> impl View {
    component(move |cx| {
        let files = completion.files;
        let running = Scan::default();
        let wanted = cx.memo(move |rt| completion.open(rt).is_some());
        let found = cx.memo(move |rt| {
            if completion.open(rt).is_none() {
                return Vec::new();
            }
            let files = files.with(rt, Option::clone);
            completion.token.with(rt, |token| match (files, token) {
                (Some(files), Some(token)) => matches(&files, &token.query),
                _ => Vec::new(),
            })
        });
        let selected = cx.signal(0_usize);
        cx.effect(move |rt| {
            // A new query starts at the top, even if it finds the same files.
            found.with(rt, |_| ());
            completion.token.with(rt, |_| ());
            selected.set(rt, 0);
        });

        keyed(
            move |rt| wanted.get(rt),
            move |cx, open| {
                if !open {
                    return vstack(()).display_none().boxed();
                }
                // One scan each time the list opens.
                files.set(cx, None);
                load(cx, &app, Rc::clone(&running), files);
                panel(app.clone(), completion, found, selected).boxed()
            },
        )
        .flex_col()
        .items_stretch()
        .shrink(0.0)
    })
}

fn panel(
    app: App,
    completion: Completion,
    found: Memo<Vec<String>>,
    selected: Signal<usize>,
) -> impl View {
    let ui = app.ui;
    let note = text(bind(move |rt| {
        let empty = found.with(rt, Vec::is_empty);
        completion
            .files
            .with(rt, |files| match files {
                None => "Listing project files…",
                Some(files) if empty && files.partial => "No matching files in the part listed",
                Some(_) if empty => "No matching files",
                Some(files) if files.partial => "Project files (only part is listed)",
                Some(_) => "Project files",
            })
            .to_owned()
    }))
    .text_size(sized(11.0))
    .text_color(tone(ui.scheme, |p| p.muted));
    let dismiss = choice(&app, "Dismiss (Esc)".into())
        .label("Dismiss file list")
        .self_start()
        .shortcut(key(NamedKey::Escape))
        .on_click({
            let memory = app.mentions.clone();
            move |cx, event| {
                event.stop_propagation();
                let start = completion.token.with(cx, |t| t.as_ref().map(|t| t.start));
                if let Some(id) = completion.id {
                    memory.set(id, start);
                }
                completion.dismissed.set(cx, start);
            }
        });
    let mut first = 0;
    let rows = keyed(
        move |rt| (found.with(rt, Clone::clone), selected.get(rt)),
        move |_, (found, chosen)| {
            let count = found.len();
            if count == 0 {
                return vstack(()).display_none().boxed();
            }
            let chosen = chosen.min(count - 1);
            let insert = |label: String, path: &str| {
                let app = app.clone();
                let path = path.to_owned();
                choice(&app.clone(), label).on_click(move |cx: &mut Cx, event| {
                    event.stop_propagation();
                    accept(cx, &app, completion, &path);
                })
            };
            first = reveal(first, chosen, count, SHOWN);
            let rows: Vec<_> = found
                .iter()
                .enumerate()
                .skip(first)
                .take(SHOWN)
                .map(|(index, path)| {
                    let row = insert(path.clone(), path)
                        .label(format!("Mention {path}"))
                        .justify_start()
                        .value(if index == chosen { "Selected" } else { "" }.to_owned());
                    if index == chosen {
                        row.bg(tone(app.ui.scheme, |p| p.raised))
                            .shortcut(key(NamedKey::Enter))
                    } else {
                        row
                    }
                })
                .collect();
            let step = |shown: &str, name: &str, named, by: usize| {
                let next = (chosen + by) % count;
                choice(&app, shown.into())
                    .label(name.to_owned())
                    .shortcut(key(named))
                    .on_click(move |cx, event| {
                        event.stop_propagation();
                        selected.set(cx, next);
                    })
            };
            vstack((
                vstack(rows).items_stretch().gap(2.0),
                hstack((
                    step("↑", "Previous file", NamedKey::ArrowUp, count - 1),
                    step("↓", "Next file", NamedKey::ArrowDown, 1),
                    insert("Insert (Tab)".into(), &found[chosen])
                        .label("Insert file")
                        .shortcut(key(NamedKey::Tab)),
                ))
                .gap(4.0),
            ))
            .items_stretch()
            .gap(2.0)
            .boxed()
        },
    );
    vstack((note, rows, dismiss))
        .role(Role::Group)
        .label("File mentions")
        .items_stretch()
        .gap(2.0)
        .p(6.0)
        .rounded(8.0)
        .border(1.0)
        .border_color(tone(ui.scheme, |p| p.border))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_end(draft: &str) -> Option<String> {
        token(draft, draft.len()).map(|token| token.query)
    }

    #[test]
    fn a_mention_is_a_word_starting_with_at_outside_fences() {
        assert_eq!(at_end("@"), Some(String::new()));
        assert_eq!(at_end("look at\n@src/li"), Some("src/li".into()));
        assert_eq!(at_end("```\ncode\n```\n@a"), Some("a".into()));
        for draft in ["", "mail a@b.c", "@done ", "```rust\n@a"] {
            assert_eq!(at_end(draft), None, "{draft}");
        }
        assert_eq!(at_end(&format!("@{}", "é".repeat(MAX_QUERY))), None);
        let inside = token("@ab cd", 2).map(|t| (t.start, t.end, t.query));
        assert_eq!(inside, Some((0, 3, "a".into())));
    }

    #[test]
    fn completing_inside_a_token_leaves_the_next_mention_intact() -> anyhow::Result<()> {
        let draft = "see @libé @other";
        for caret in [5, 6, 8, 10] {
            let word = token(draft, caret).ok_or_else(|| anyhow::anyhow!("token missing"))?;
            assert_eq!(
                complete(draft, &word, "src/lib.rs"),
                "see [@lib.rs](src/lib.rs) @other"
            );
        }
        Ok(())
    }

    #[test]
    fn edits_give_the_caret_and_move_or_drop_a_dismissal() {
        let edit = change("é @a", "é x@a");
        assert_eq!(edit.new_end, 4);
        assert_eq!(moved(3, edit, "é x@a"), Some(4));
        assert_eq!(moved(0, change("@a", "@ab"), "@ab"), Some(0));
        assert_eq!(moved(0, change("@", ""), ""), None);
        assert_eq!(change("è", "é").new_end, 2);
    }

    #[test]
    fn completion_replaces_the_word_with_an_encoded_link() {
        let draft = "see @no now";
        let Some(word) = token(draft, 7) else {
            panic!("no mention");
        };
        assert_eq!(
            complete(draft, &word, "a b/[x](1):~é.md"),
            "see [@\\[x\\](1):~é.md](a%20b/%5Bx%5D%281%29%3A%7Eé.md) now"
        );
    }

    #[test]
    fn scanning_is_shallow_first_and_ranking_prefers_names() -> std::io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        for path in ["src/deep", "target", ".git"] {
            std::fs::create_dir_all(root.join(path))?;
        }
        for path in [
            "src/deep/main.rs",
            "src/domain.rs",
            "main.rs",
            "target/main.o",
            ".git/main",
            ".env",
        ] {
            std::fs::write(root.join(path), "")?;
        }
        let files = scan(root, true);
        assert!(!files.partial);
        assert_eq!(files.list.len(), 3);
        assert_eq!(
            matches(&files, "MAIN"),
            ["main.rs", "src/deep/main.rs", "src/domain.rs"]
        );
        assert_eq!(files.ranked("main", 1), (3, vec!["main.rs"]));
        assert_eq!(files.ranked("main", 0), (3, Vec::<&str>::new()));
        assert_eq!(scan(root, false).list.len(), 4);
        Ok(())
    }
}
