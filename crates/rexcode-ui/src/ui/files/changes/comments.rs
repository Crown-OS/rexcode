//! Review comments written between the rows of a diff.
//!
//! Comments and unfinished drafts are held in memory on the UI thread, apart
//! for each project, and are never written or sent anywhere. Each one follows
//! its line into a reloaded diff only when that is beyond doubt, and is
//! otherwise shown as outdated above the diff.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use crownui::prelude::*;

use super::super::super::markdown::mounted;
use super::super::super::theme::typography::sized;
use super::super::super::theme::{Look, tone};
use super::super::super::{accented, set};
use super::{Key, Line, Local, item_key};

/// Every entry of the list is a whole number of these tall, so that positions
/// in it are known without measuring.
pub(super) const ROW_HEIGHT: f32 = 20.0;
const COMPOSER_ROWS: usize = 7;
const MAX_COMMENTS: usize = 100;
const MAX_CHARS: usize = 1000;
const WRAP: usize = 70;
const MAX_BODY_ROWS: usize = 30;
const WIDTH: f32 = 560.0;

/// What identifies the commented line.
#[derive(Clone, Debug)]
struct Anchor {
    diff: u64,
    /// Position among the lines of that diff.
    at: usize,
    number: u32,
    removed: bool,
    text: Arc<str>,
    around: [Option<Arc<str>>; 2],
    /// Whether no other line looked the same.
    distinct: bool,
}

fn fingerprint(lines: &[Line]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for line in lines {
        (line.old, line.new, &line.text).hash(&mut hasher);
    }
    hasher.finish()
}

fn is_code(line: &Line) -> bool {
    line.old.is_some() || line.new.is_some()
}

fn around(lines: &[Line], at: usize) -> [Option<Arc<str>>; 2] {
    [at.checked_sub(1), at.checked_add(1)].map(|i| {
        i.and_then(|i| lines.get(i))
            .filter(|line| is_code(line))
            .map(|line| line.text.clone())
    })
}

impl Anchor {
    /// `index` is the [`Line::index`] of a line of code.
    fn new(lines: &[Line], index: usize) -> Option<Self> {
        let at = lines.iter().position(|line| line.index == index)?;
        let line = &lines[at];
        let mut anchor = Self {
            diff: fingerprint(lines),
            at,
            number: line.new.or(line.old)?,
            removed: line.new.is_none(),
            text: line.text.clone(),
            around: around(lines, at),
            distinct: false,
        };
        anchor.distinct = (0..lines.len())
            .filter(|&i| anchor.matches(lines, i))
            .count()
            == 1;
        Some(anchor)
    }

    fn matches(&self, lines: &[Line], at: usize) -> bool {
        let line = &lines[at];
        is_code(line)
            && line.new.is_none() == self.removed
            && line.text == self.text
            && around(lines, at) == self.around
    }

    /// The line this now refers to, or `None` if that is in any doubt.
    fn locate<'a>(&self, lines: &'a [Line], diff: u64) -> Option<&'a Line> {
        if diff == self.diff {
            return lines.get(self.at);
        }
        if !self.distinct {
            return None;
        }
        let mut found = (0..lines.len()).filter(|&i| self.matches(lines, i));
        let first = found.next()?;
        found.next().is_none().then(|| &lines[first])
    }

    fn place(&self, line: Option<&Line>) -> String {
        let side = if self.removed { "old line" } else { "line" };
        let number = line
            .and_then(|line| line.new.or(line.old))
            .unwrap_or(self.number);
        format!("{side} {number}")
    }
}

struct Comment {
    id: u64,
    file: Key,
    anchor: Anchor,
    body: String,
}

struct Draft {
    anchor: Anchor,
    body: String,
}

/// The comments on one project.
#[derive(Default)]
struct Book {
    comments: Vec<Comment>,
    drafts: BTreeMap<Key, Draft>,
    next: u64,
}

impl Book {
    /// Starts a comment on a line. Text already typed for this file moves along.
    fn open(&mut self, file: Key, anchor: Anchor) {
        let body = self
            .drafts
            .remove(&file)
            .map_or_else(String::new, |d| d.body);
        self.drafts.insert(file, Draft { anchor, body });
    }

    fn submit(&mut self, file: &Key, lines: &[Line]) -> Result<(), &'static str> {
        let draft = self.drafts.get(file).ok_or("There is no comment to add.")?;
        let body = draft.body.trim();
        if body.is_empty() {
            return Err("Write a comment first.");
        }
        if body.chars().count() > MAX_CHARS {
            return Err("Comments are limited to 1000 characters.");
        }
        if self.comments.len() >= MAX_COMMENTS {
            return Err("Remove a comment before adding more.");
        }
        let diff = fingerprint(lines);
        let line = draft
            .anchor
            .locate(lines, diff)
            .ok_or("The diff changed. Choose the line again.")?;
        // Anchored afresh to the diff being looked at.
        let anchor = Anchor::new(lines, line.index).ok_or("Choose a line of code.")?;
        let body = body.to_owned();
        self.drafts.remove(file);
        self.next += 1;
        self.comments.push(Comment {
            id: self.next,
            file: file.clone(),
            anchor,
            body,
        });
        Ok(())
    }

    /// What goes between the rows of this file's diff, each with the index of
    /// the line it follows. Outdated entries follow none.
    fn attached(&self, file: &Key, lines: &[Line], revision: u64) -> Vec<(Option<usize>, Shown)> {
        let draft = self.drafts.get(file);
        let mut comments = self.comments.iter().filter(|c| c.file == *file).peekable();
        if lines.is_empty() || (draft.is_none() && comments.peek().is_none()) {
            return Vec::new();
        }
        let diff = fingerprint(lines);
        let mut found: Vec<_> = comments
            .map(|comment| {
                let line = comment.anchor.locate(lines, diff);
                let place = comment.anchor.place(line);
                let title = match line {
                    Some(_) => format!("Comment on {place}"),
                    None => format!("Outdated comment on {place}"),
                };
                let shown = Shown::Comment {
                    revision,
                    id: comment.id,
                    title,
                    body: wrap(&comment.body),
                };
                (line.map(|l| l.index), shown)
            })
            .collect();
        if let Some(draft) = draft {
            let line = draft.anchor.locate(lines, diff).map(|l| l.index);
            found.push((line, Shown::Composer { revision, line }));
        }
        found
    }
}

/// Splits a comment into rows of bounded width.
fn wrap(body: &str) -> Vec<String> {
    let mut rows = Vec::new();
    for line in body.lines() {
        let mut row = String::new();
        let mut width = 0;
        for word in line.split_inclusive(' ') {
            let length = word.chars().count();
            if width > 0 && width + length > WRAP {
                rows.push(std::mem::take(&mut row));
                width = 0;
            }
            for c in word.chars() {
                if width == WRAP {
                    rows.push(std::mem::take(&mut row));
                    width = 0;
                }
                row.push(c);
                width += 1;
            }
        }
        rows.push(row);
    }
    if rows.len() > MAX_BODY_ROWS {
        rows.truncate(MAX_BODY_ROWS);
        rows.push("…".to_owned());
    }
    rows
}

/// One entry of the diff's list. `revision` sets apart the rows of each diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Shown {
    Row {
        revision: u64,
        index: usize,
    },
    Composer {
        revision: u64,
        /// `None` once the draft's line cannot be found.
        line: Option<usize>,
    },
    Comment {
        revision: u64,
        id: u64,
        title: String,
        body: Vec<String>,
    },
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum ShownKey {
    Row(u64, usize),
    Composer(u64, Option<usize>),
    Comment(u64, u64, String),
}

impl Shown {
    pub(super) fn key(&self) -> ShownKey {
        match self {
            Self::Row { revision, index } => ShownKey::Row(*revision, *index),
            Self::Composer { revision, line } => ShownKey::Composer(*revision, *line),
            Self::Comment {
                revision,
                id,
                title,
                ..
            } => ShownKey::Comment(*revision, *id, title.clone()),
        }
    }

    /// Height in units of [`ROW_HEIGHT`].
    pub(super) fn rows(&self) -> usize {
        match self {
            Self::Row { .. } => 1,
            Self::Composer { .. } => COMPOSER_ROWS,
            Self::Comment { body, .. } => body.len() + 1,
        }
    }
}

/// Puts `attached` after the diff rows it belongs to. `rows` gives the line
/// indices each diff row shows. Also returns where each of `hunks`, which are
/// diff rows, ended up, counted in units of [`ROW_HEIGHT`].
pub(super) fn interleave(
    rows: impl Iterator<Item = [Option<usize>; 2]>,
    revision: u64,
    attached: &[(Option<usize>, Shown)],
    hunks: &[usize],
) -> (Vec<Shown>, Vec<usize>) {
    let mut shown = Vec::new();
    let mut places = Vec::with_capacity(hunks.len());
    let mut units = 0;
    let mut add = |entry: Shown, units: &mut usize| {
        *units += entry.rows();
        shown.push(entry);
    };
    for (line, entry) in attached {
        if line.is_none() {
            add(entry.clone(), &mut units);
        }
    }
    for (index, lines) in rows.enumerate() {
        if hunks.binary_search(&index).is_ok() {
            places.push(units);
        }
        add(Shown::Row { revision, index }, &mut units);
        for (line, entry) in attached {
            if line.is_some() && lines.contains(line) {
                add(entry.clone(), &mut units);
            }
        }
    }
    (shown, places)
}

thread_local! {
    // Outlives the Changes view, which is dropped whenever it is hidden.
    static BOOKS: RefCell<BTreeMap<PathBuf, Book>> = const { RefCell::new(BTreeMap::new()) };
}

#[derive(Clone, Copy)]
pub(super) struct State {
    root: Signal<PathBuf>,
    /// Bumped when comments or the place of a draft change.
    pub(super) changed: Signal<u64>,
    /// Set when a comment is opened, until its form has taken the keyboard.
    fresh: Signal<bool>,
}

impl State {
    pub(super) fn new(cx: &mut Cx, root: PathBuf) -> Self {
        Self {
            root: cx.signal(root),
            changed: cx.signal(0),
            fresh: cx.signal(false),
        }
    }

    fn book<R>(self, rt: &mut Runtime, action: impl FnOnce(&mut Book) -> R) -> R {
        let root = self.root.with_untracked(rt, Clone::clone);
        BOOKS.with_borrow_mut(|books| action(books.entry(root).or_default()))
    }

    fn bump(self, rt: &mut Runtime) {
        self.changed.update(rt, |n| *n = n.wrapping_add(1));
    }

    /// Entries for the open change's diff. Does not track what it reads.
    pub(super) fn attached(
        self,
        rt: &mut Runtime,
        local: Local,
        revision: u64,
    ) -> Vec<(Option<usize>, Shown)> {
        let Some(file) = open_file(rt, local) else {
            return Vec::new();
        };
        let root = self.root.with_untracked(rt, Clone::clone);
        local.lines.with_untracked(rt, |lines| {
            BOOKS.with_borrow(|books| {
                books
                    .get(&root)
                    .map_or_else(Vec::new, |book| book.attached(&file, lines, revision))
            })
        })
    }

    /// Opens the form under the line of the open diff with this index.
    pub(super) fn open(self, cx: &mut Cx, local: Local, index: usize) {
        let Some(file) = open_file(cx, local) else {
            return;
        };
        let Some(anchor) = local
            .lines
            .with_untracked(cx, |lines| Anchor::new(lines, index))
        else {
            return;
        };
        self.book(cx, |book| book.open(file, anchor));
        set(cx, self.fresh, true);
        self.bump(cx);
    }
}

fn open_file(rt: &mut Runtime, local: Local) -> Option<Key> {
    local
        .wanted
        .with_untracked(rt, |(_, item)| item.as_ref().map(item_key))
}

fn small(scheme: Signal<Look>, content: String) -> impl View {
    text(content)
        .text_size(sized(12.0))
        .text_color(tone(scheme, |p| p.muted))
        .truncate()
}

/// The form for the open file's draft. `place` is how many rows lie above it.
pub(super) fn composer(
    scheme: Signal<Look>,
    local: Local,
    state: State,
    stale: bool,
    place: usize,
    handle: ScrollHandle,
) -> impl View {
    component(move |cx| {
        let file = open_file(cx, local);
        let (body, title) = state.book(cx, |book| {
            file.as_ref()
                .and_then(|file| book.drafts.get(file))
                .map_or_else(Default::default, |draft| {
                    (draft.body.clone(), draft.anchor.place(None))
                })
        });
        let title = if stale {
            format!("The diff changed at {title}. Choose a line again to keep this text.")
        } else {
            "New comment".to_owned()
        };
        let value = cx.signal(body);
        let status = cx.signal(String::new());
        let fresh = state.fresh.with_untracked(cx, |fresh| *fresh);
        set(cx, state.fresh, false);
        if fresh {
            // Once the list has grown by the form, bring all of it into view.
            let bottom = (place + COMPOSER_ROWS) as f32 * ROW_HEIGHT;
            let mut revealed = false;
            cx.effect(move |rt| {
                let content = handle.content_size().get(rt).height;
                if revealed || content + 0.5 < bottom {
                    return;
                }
                revealed = true;
                let offset = handle.offset().with_untracked(rt, |offset| *offset);
                let height = handle.size().with_untracked(rt, |size| size.height);
                if bottom > offset.y + height {
                    handle.scroll_to_offset(rt, Vector::new(offset.x, bottom - height));
                }
            });
        }
        let submit = move |cx: &mut Cx| {
            let Some(file) = open_file(cx, local) else {
                return;
            };
            let lines = local.lines.with_untracked(cx, Clone::clone);
            match state.book(cx, |book| book.submit(&file, &lines)) {
                Ok(()) => state.bump(cx),
                Err(error) => status.set(cx, error.to_owned()),
            }
        };
        let field = text_area(value, "Comment")
            .label("Comment")
            .h(64.0)
            .on_input(move |cx, _| {
                let typed = value.get(cx);
                if let Some(file) = open_file(cx, local) {
                    state.book(cx, |book| {
                        if let Some(draft) = book.drafts.get_mut(&file) {
                            draft.body = typed;
                        }
                    });
                }
            })
            .on_submit(move |cx, _| submit(cx));
        vstack((
            small(scheme, title),
            mounted(field, move |cx: &mut Cx, node| {
                if fresh {
                    cx.request_focus(node);
                }
            }),
            hstack((
                accented(button("Comment"), scheme)
                    .disabled(stale)
                    .on_click(move |cx, _| submit(cx)),
                button("Cancel")
                    .bg(tone(scheme, |p| p.raised))
                    .on_click(move |cx, _| {
                        if let Some(file) = open_file(cx, local) {
                            state.book(cx, |book| book.drafts.remove(&file));
                            state.bump(cx);
                        }
                    }),
                text(bind(move |rt| status.get(rt)))
                    .text_size(sized(12.0))
                    .truncate(),
            ))
            .items_center()
            .gap(8.0),
        ))
        .items_stretch()
        .gap(4.0)
        .px(6.0)
        .h(COMPOSER_ROWS as f32 * ROW_HEIGHT)
        .max_w(WIDTH)
        .overflow_hidden()
        .bg(tone(scheme, |p| p.surface))
    })
}

pub(super) fn comment(
    scheme: Signal<Look>,
    state: State,
    id: u64,
    title: String,
    body: Vec<String>,
) -> impl View {
    let height = (body.len() + 1) as f32 * ROW_HEIGHT;
    let remove = format!(
        "Remove {}",
        title
            .replacen("Comment", "comment", 1)
            .replacen("Outdated", "outdated", 1)
    );
    let body: Vec<_> = body
        .into_iter()
        .map(|row| {
            text(row)
                .text_size(sized(12.0))
                .h(ROW_HEIGHT)
                .shrink(0.0)
                .truncate()
        })
        .collect();
    vstack((
        hstack((
            small(scheme, title),
            button("Remove")
                .label(remove)
                .h(ROW_HEIGHT)
                .p(0.0)
                .text_size(sized(12.0))
                .bg(tone(scheme, |p| p.raised))
                .on_click(move |cx, _| {
                    state.book(cx, |book| book.comments.retain(|c| c.id != id));
                    state.bump(cx);
                }),
        ))
        .items_center()
        .gap(8.0)
        .h(ROW_HEIGHT)
        .shrink(0.0),
        vstack(body).items_stretch(),
    ))
    .items_stretch()
    .px(6.0)
    .h(height)
    .max_w(WIDTH)
    .overflow_hidden()
    .bg(tone(scheme, |p| p.surface))
}

#[cfg(test)]
mod tests {
    use super::super::{UNSTAGED, parse};
    use super::*;

    fn lines(patch: &str) -> Vec<Line> {
        parse(patch.as_bytes()).0
    }

    const PATCH: &str = "@@ -1,3 +1,3 @@\n a\n-b\n+c\n d\n";

    #[test]
    fn follows_a_line_only_without_doubt() -> anyhow::Result<()> {
        let before = lines(PATCH);
        let anchor = Anchor::new(&before, 3).ok_or_else(|| anyhow::anyhow!("a line of code"))?;
        let find = |patch: &str| {
            let after = lines(patch);
            anchor
                .locate(&after, fingerprint(&after))
                .and_then(|line| line.new)
        };
        assert_eq!(find(PATCH), Some(2));
        assert_eq!(find("@@ -5,3 +9,3 @@\n a\n-b\n+c\n d\n"), Some(10));
        assert_eq!(find("@@ -1,3 +1,3 @@\n a\n-b\n+changed\n d\n"), None);
        let twice = format!("{PATCH}@@ -9,3 +9,3 @@\n a\n-b\n+c\n d\n");
        assert_eq!(find(&twice), None);
        assert!(Anchor::new(&before, 0).is_none(), "a hunk header");
        Ok(())
    }

    #[test]
    fn refuses_to_comment_on_a_changed_line_and_keeps_the_text() -> anyhow::Result<()> {
        let file: Key = (UNSTAGED, "a".into());
        let before = lines(PATCH);
        let mut book = Book::default();
        book.open(
            file.clone(),
            Anchor::new(&before, 3).ok_or_else(|| anyhow::anyhow!("code"))?,
        );
        book.drafts
            .get_mut(&file)
            .ok_or_else(|| anyhow::anyhow!("draft"))?
            .body = "why".into();
        let after = lines("@@ -1 +1 @@\n-b\n+z\n");
        assert!(book.submit(&file, &after).is_err());
        assert_eq!(book.drafts[&file].body, "why");
        assert_eq!(book.attached(&file, &after, 0)[0].0, None);
        assert!(book.submit(&file, &before).is_ok());
        assert_eq!(book.attached(&file, &before, 0)[0].0, Some(3));
        assert_eq!(book.attached(&file, &after, 0)[0].0, None);
        let other: Key = (UNSTAGED, "b".into());
        assert!(book.attached(&other, &before, 0).is_empty());
        Ok(())
    }

    #[test]
    fn places_entries_after_their_rows_and_moves_hunks() {
        let composer = Shown::Composer {
            revision: 1,
            line: Some(1),
        };
        let rows = [[Some(0), None], [Some(1), Some(2)], [Some(3), None]];
        let (shown, hunks) = interleave(rows.into_iter(), 1, &[(Some(1), composer)], &[0, 2]);
        assert_eq!(shown.len(), 4);
        assert!(matches!(shown[2], Shown::Composer { .. }));
        assert_eq!(hunks, [0, 2 + COMPOSER_ROWS]);
    }

    #[test]
    fn wraps_long_comments() {
        assert_eq!(wrap("a\nb"), ["a", "b"]);
        let rows = wrap(&"é".repeat(WRAP + 1));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].chars().count(), WRAP);
        assert_eq!(wrap(&"x\n".repeat(100)).len(), MAX_BODY_ROWS + 1);
    }
}
