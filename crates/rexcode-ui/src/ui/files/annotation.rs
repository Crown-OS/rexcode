//! Review notes anchored to lines of local files, staged into a chat draft.
//!
//! Notes live in memory while the app runs, apart for each project. Staging
//! only appends to the selected chat's draft; nothing is sent. A note follows
//! its line when the surrounding lines identify it without doubt, and is
//! flagged as stale otherwise.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;

use crownui::ext::{Key, NamedKey};
use crownui::prelude::*;

use super::super::theme::tone;
use super::super::theme::typography::sized;
use super::super::{App, accented, set};
use crate::Controller;
use crate::files::Files;

/// Notes kept for one project.
const MAX_NOTES: usize = 100;
const MAX_NOTE_CHARS: usize = 1000;
/// Notes staged into a draft at once.
const MAX_STAGED: usize = 24;
/// Staging never grows a draft beyond this many bytes.
const MAX_DRAFT_BYTES: usize = 64 * 1024;
/// Lines of context compared on each side.
const CONTEXT: usize = 2;
const HEADING: &str = "Review comments (each cites the workspace file and line it belongs to):";

type Side = [Option<u64>; CONTEXT];

/// What identifies a line. Only hashes are kept, so long lines cost nothing.
struct Anchor {
    line: usize,
    text: u64,
    before: Side,
    after: Side,
    /// Whether no other line had the same text.
    unique: bool,
    /// Whether no other line had the same text and context.
    distinct: bool,
    file: u64,
}

fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// The hashed lines of one version of a file.
struct Lines {
    hashes: Vec<u64>,
    file: u64,
}

impl Lines {
    fn new(text: &str) -> Self {
        // A final line break does not start a line that can be noted.
        let body = text.strip_suffix('\n').unwrap_or(text);
        let hashes = if text.is_empty() {
            Vec::new()
        } else {
            body.split('\n')
                .map(|line| hash(line.strip_suffix('\r').unwrap_or(line)))
                .collect()
        };
        Self {
            hashes,
            file: hash(text),
        }
    }

    fn sides(&self, at: usize) -> (Side, Side) {
        let before = std::array::from_fn(|n| {
            at.checked_sub(n + 1)
                .and_then(|i| self.hashes.get(i))
                .copied()
        });
        let after = std::array::from_fn(|n| self.hashes.get(at + n + 1).copied());
        (before, after)
    }

    fn anchor(&self, line: usize) -> Option<Anchor> {
        let text = *self.hashes.get(line)?;
        let (before, after) = self.sides(line);
        let same = || (0..self.hashes.len()).filter(|&i| self.hashes[i] == text);
        Some(Anchor {
            line,
            text,
            before,
            after,
            unique: same().count() == 1,
            distinct: same().filter(|&i| self.sides(i) == (before, after)).count() == 1,
            file: self.file,
        })
    }

    /// Where the anchored line is now, or `None` if that is in any doubt.
    fn locate(&self, anchor: &Anchor) -> Option<usize> {
        if self.file == anchor.file {
            return Some(anchor.line);
        }
        if !anchor.distinct {
            return None;
        }
        let (mut same, mut full, mut partial) = (0, None, None);
        for (at, &text) in self.hashes.iter().enumerate() {
            if text != anchor.text {
                continue;
            }
            same += 1;
            let (before, after) = self.sides(at);
            match (before == anchor.before, after == anchor.after) {
                (true, true) if full.is_some() => return None,
                (true, true) => full = Some(at),
                (true, false) | (false, true) => partial = Some(at),
                (false, false) => {}
            }
        }
        match full {
            Some(at) => Some(at),
            // One side is enough only for a line whose text is unmistakable.
            None if anchor.unique && same == 1 => partial,
            _ => None,
        }
    }
}

struct Note {
    id: u64,
    path: String,
    anchor: Anchor,
    /// Where it was when its file was last checked.
    seen: Option<usize>,
    selected: bool,
    body: String,
}

impl Note {
    fn cite(&self) -> String {
        let path = self.path.replace(char::is_control, "?");
        format!("{path}:{}", self.seen.unwrap_or(self.anchor.line) + 1)
    }
}

#[derive(Default)]
struct Notes {
    notes: Vec<Note>,
    next: u64,
    open: bool,
    /// The text file last seen in the editor, which the form belongs to.
    file: String,
    /// The unfinished note in the form.
    line: String,
    body: String,
    editing: Option<u64>,
    /// The line offered when editing started.
    offered: String,
}

impl Notes {
    fn sync(&mut self, path: &str, text: &str) {
        if !self.notes.iter().any(|note| note.path == path) {
            return;
        }
        let lines = Lines::new(text);
        for note in self.notes.iter_mut().filter(|note| note.path == path) {
            note.seen = lines.locate(&note.anchor);
        }
    }

    /// Another file ends an edit, and a line number typed for the last one.
    /// The words of a new note are kept.
    fn follow(&mut self, path: &str) {
        if self.file == path {
            return;
        }
        if !self.file.is_empty() {
            if self.editing.is_some() {
                self.clear_form();
            } else {
                self.line.clear();
            }
        }
        path.clone_into(&mut self.file);
    }

    fn clear_form(&mut self) {
        self.line.clear();
        self.body.clear();
        self.offered.clear();
        self.editing = None;
    }

    /// Adds the note in the form, or saves the one being edited. `open` is the
    /// path and text in the editor, if it holds text.
    fn submit(&mut self, open: Option<(&str, &str)>) -> Result<(), String> {
        let body = self.body.trim().to_owned();
        if body.is_empty() {
            return Err("Write a note first.".into());
        }
        if body.chars().count() > MAX_NOTE_CHARS {
            return Err(format!("Notes are limited to {MAX_NOTE_CHARS} characters."));
        }
        let editing = self
            .editing
            .and_then(|id| self.notes.iter().position(|note| note.id == id));
        let wanted = self.line.trim();
        // An untouched or blank line keeps the anchor of an edited note.
        let keep = editing.is_some() && (wanted.is_empty() || wanted == self.offered);
        let place = if keep {
            None
        } else {
            let (path, text) = open.ok_or("Open a text file first.")?;
            if editing.is_some_and(|at| self.notes[at].path != path) {
                return Err("Open the note's file to move it.".into());
            }
            let lines = Lines::new(text);
            let anchor = wanted
                .parse::<usize>()
                .ok()
                .and_then(|line| lines.anchor(line.checked_sub(1)?))
                .ok_or_else(|| format!("Enter a line from 1 to {}.", lines.hashes.len()))?;
            Some((path, anchor))
        };
        match (editing, place) {
            (Some(at), place) => {
                let note = &mut self.notes[at];
                note.body = body;
                if let Some((_, anchor)) = place {
                    note.seen = Some(anchor.line);
                    note.anchor = anchor;
                }
            }
            (None, Some((path, anchor))) => {
                if self.notes.len() >= MAX_NOTES {
                    return Err(format!("A project holds at most {MAX_NOTES} notes."));
                }
                self.next += 1;
                self.notes.push(Note {
                    id: self.next,
                    path: path.to_owned(),
                    seen: Some(anchor.line),
                    anchor,
                    selected: false,
                    body,
                });
            }
            (None, None) => return Err("Enter a line.".into()),
        }
        self.clear_form();
        Ok(())
    }

    fn edit(&mut self, id: u64) {
        let Some(note) = self.notes.iter().find(|note| note.id == id) else {
            return;
        };
        self.offered = note
            .seen
            .map_or_else(String::new, |line| (line + 1).to_string());
        self.line.clone_from(&self.offered);
        self.body.clone_from(&note.body);
        self.editing = Some(id);
    }

    fn remove(&mut self, id: u64) {
        self.notes.retain(|note| note.id != id);
        if self.editing == Some(id) {
            self.clear_form();
        }
    }

    /// The selected notes as a block for a message. `caveat` qualifies the
    /// location of a note in the named file.
    fn block(&self, caveat: impl Fn(&str) -> &'static str) -> Option<String> {
        let mut chosen: Vec<_> = self.notes.iter().filter(|note| note.selected).collect();
        if chosen.is_empty() {
            return None;
        }
        let line = |note: &Note| note.seen.unwrap_or(note.anchor.line);
        chosen.sort_by(|a, b| (&a.path, line(a), a.id).cmp(&(&b.path, line(b), b.id)));
        let mut block = HEADING.to_owned();
        for note in chosen {
            let stale = if note.seen.is_none() {
                " (stale location, verify before changing)"
            } else {
                ""
            };
            block.push_str(&format!(
                "\n- {}{stale}{}: {}",
                note.cite(),
                caveat(&note.path),
                note.body
            ));
        }
        Some(block)
    }

    fn rows(&self) -> Vec<Row> {
        self.notes
            .iter()
            .zip(1..)
            .map(|(note, number)| Row {
                id: note.id,
                number,
                cite: note.cite(),
                stale: note.seen.is_none(),
                selected: note.selected,
                body: note.body.clone(),
            })
            .collect()
    }
}

#[derive(Clone, Default)]
pub(in crate::ui) struct Projects(Rc<RefCell<BTreeMap<PathBuf, Notes>>>);

#[derive(Clone, PartialEq)]
struct Row {
    id: u64,
    /// Its place in the list, which closes up when a note is removed.
    number: usize,
    cite: String,
    stale: bool,
    selected: bool,
    body: String,
}

fn row_key(row: &Row) -> u64 {
    row.id
}

#[derive(Clone, Copy)]
struct Shown {
    rows: Signal<Vec<Row>>,
    open: Signal<bool>,
    line: Signal<String>,
    body: Signal<String>,
    editing: Signal<bool>,
    status: Signal<String>,
}

#[derive(Clone)]
struct Panel {
    app: App,
    shown: Shown,
}

/// The path and text in the editor, unless it holds an image or nothing.
fn editor_text(files: &Files) -> Option<(&str, &str)> {
    let path = files.path().filter(|_| files.picture_id().is_none())?;
    Some((path, files.text()))
}

impl Panel {
    /// Runs `action` on the open project's notes, checked against the editor,
    /// and shows the result.
    fn with<R>(&self, rt: &mut Runtime, action: impl FnOnce(&mut Notes, &Files) -> R) -> Option<R> {
        self.update(rt, |_, notes, files| {
            if let Some((path, text)) = editor_text(files) {
                notes.follow(path);
                notes.sync(path, text);
            }
            action(notes, files)
        })
    }

    // Editing the note itself must not scan the file or rebuild the list.
    fn form(&self, edit: impl FnOnce(&mut Notes)) {
        let controller = self.app.controller.borrow();
        if let Some(controller) = controller.as_ref() {
            let mut projects = self.app.notes.0.borrow_mut();
            let notes = projects
                .entry(controller.files().root().to_path_buf())
                .or_default();
            edit(notes);
        }
    }

    fn update<R>(
        &self,
        rt: &mut Runtime,
        action: impl FnOnce(&mut Runtime, &mut Notes, &Files) -> R,
    ) -> Option<R> {
        let (result, rows, open, line, body, editing) = {
            let controller = self.app.controller.try_borrow().ok()?;
            let files = controller.as_ref()?.files();
            let mut projects = self.app.notes.0.borrow_mut();
            let notes = projects.entry(files.root().to_path_buf()).or_default();
            let result = action(rt, notes, files);
            (
                result,
                notes.rows(),
                notes.open,
                notes.line.clone(),
                notes.body.clone(),
                notes.editing.is_some(),
            )
        };
        let shown = self.shown;
        set(rt, shown.rows, rows);
        set(rt, shown.open, open);
        set(rt, shown.line, line);
        set(rt, shown.body, body);
        set(rt, shown.editing, editing);
        Some(result)
    }

    /// Empties the form, leaving the keyboard where it is. Says whether there
    /// was anything to drop.
    fn cancel(&self, cx: &mut Cx) -> bool {
        let dropped = self.with(cx, |notes, _| {
            let filled =
                notes.editing.is_some() || !notes.line.is_empty() || !notes.body.is_empty();
            notes.clear_form();
            filled
        });
        set(cx, self.shown.status, String::new());
        dropped == Some(true)
    }

    fn submit(&self, cx: &mut Cx) {
        let result = self.with(cx, |notes, files| notes.submit(editor_text(files)));
        if let Some(result) = result {
            set(cx, self.shown.status, result.err().unwrap_or_default());
        }
        // Again, to check the new anchor and show it.
        self.with(cx, |_, _| ());
    }

    /// Appends the selected notes to the selected chat's draft.
    fn stage(&self, cx: &mut Cx) {
        let target = {
            let controller = self.app.controller.borrow();
            let model = controller.as_ref().map(Controller::model);
            model.and_then(|model| {
                let id = model.selected()?;
                let chat = model.conversation(id)?;
                Some((id, chat.draft().to_owned(), chat.is_sending()))
            })
        };
        let Some((id, draft, sending)) = target else {
            set(cx, self.shown.status, "Open a chat first.".into());
            return;
        };
        if sending {
            let status = "The chat is still sending. Try again shortly.";
            set(cx, self.shown.status, status.into());
            return;
        }
        let staged = self.with(cx, |notes, files| -> Result<String, &'static str> {
            let open = editor_text(files).map(|(path, _)| path);
            let block = notes.block(|path| {
                if open != Some(path) {
                    " (not rechecked, file is not open)"
                } else if files.conflicted() {
                    " (line in the editor, which differs from disk)"
                } else if files.dirty() {
                    " (line in unsaved editor text)"
                } else {
                    ""
                }
            });
            let block = block.ok_or("Select notes to stage.")?;
            if notes.notes.iter().filter(|note| note.selected).count() > MAX_STAGED {
                return Err("Stage at most 24 notes at a time.");
            }
            let draft = if draft.is_empty() {
                block
            } else {
                format!("{draft}\n\n{block}")
            };
            if draft.len() > MAX_DRAFT_BYTES {
                return Err("The draft would be too long. Select fewer notes.");
            }
            for note in &mut notes.notes {
                note.selected = false;
            }
            Ok(draft)
        });
        match staged {
            Some(Ok(draft)) => {
                self.app
                    .act(cx, |controller| controller.set_draft_for(id, draft));
                let status = "Added to the chat draft. Nothing was sent.";
                set(cx, self.shown.status, status.into());
            }
            Some(Err(error)) => set(cx, self.shown.status, error.into()),
            None => {}
        }
    }
}

/// The notes below the editor, folded away until asked for.
pub(super) fn view(app: App) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let panel = Panel {
            shown: Shown {
                rows: cx.signal(Vec::new()),
                open: cx.signal(false),
                line: cx.signal(String::new()),
                body: cx.signal(String::new()),
                editing: cx.signal(false),
                status: cx.signal(String::new()),
            },
            app,
        };
        let shown = panel.shown;
        let watching = panel.clone();
        cx.effect(move |rt| {
            // Both change after the editor's path and text do.
            ui.chrome.with(rt, |_| ());
            ui.file_text.with(rt, |_| ());
            let version = ui.file_text_version.get(rt);
            // While those are being replaced they may not belong together.
            let settled = watching
                .app
                .controller
                .try_borrow()
                .ok()
                .and_then(|c| c.as_ref().map(|c| c.files().text_version() == version));
            if settled != Some(true) {
                return;
            }
            // Typing reaches the editor's signal before it reaches `Files`.
            let typed = ui.file_text;
            watching.update(rt, |rt, notes, files| {
                if let Some((path, _)) = editor_text(files) {
                    notes.follow(path);
                    typed.with_untracked(rt, |text| notes.sync(path, text));
                }
            });
        });

        let toggle = panel.clone();
        let line_input = panel.clone();
        let body_input = panel.clone();
        let line_submit = panel.clone();
        let body_submit = panel.clone();
        let add = panel.clone();
        let cancel = panel.clone();
        let stage = panel.clone();
        let each = panel.clone();
        let line_escape = panel.clone();
        let body_escape = panel.clone();

        let form = hstack((
            text_field(shown.line, "Line")
                .label("Note line")
                .w(70.0)
                .shrink(0.0)
                .on_input(move |cx, _| {
                    let line = shown.line.get(cx);
                    line_input.form(|notes| notes.line = line);
                })
                .on_submit(move |cx, _| line_submit.submit(cx))
                .on_key_down(move |cx, event| {
                    if event.key == Key::Named(NamedKey::Escape) && line_escape.cancel(cx) {
                        event.prevent_default();
                    }
                }),
            text_field(shown.body, "Note on this line")
                .label("Note text")
                .flex_1()
                .min_w(0.0)
                .on_input(move |cx, _| {
                    let body = shown.body.get(cx);
                    body_input.form(|notes| notes.body = body);
                })
                .on_submit(move |cx, _| body_submit.submit(cx))
                .on_key_down(move |cx, event| {
                    if event.key == Key::Named(NamedKey::Escape) && body_escape.cancel(cx) {
                        event.prevent_default();
                    }
                }),
            button(bind(move |rt| {
                if shown.editing.get(rt) {
                    "Save note".to_owned()
                } else {
                    "Add note".to_owned()
                }
            }))
            .bg(tone(ui.scheme, |p| p.raised))
            .on_click(move |cx, _| add.submit(cx)),
            button("Cancel edit")
                .bg(tone(ui.scheme, |p| p.raised))
                .hidden(bind(move |rt| !shown.editing.get(rt)))
                .on_click(move |cx, _| {
                    cancel.cancel(cx);
                }),
        ))
        .gap(8.0);

        let list = scroll_view(
            for_each(shown.rows, row_key, move |_, item| row(each.clone(), item))
                .flex_col()
                .items_stretch(),
        )
        .h(120.0)
        .shrink(0.0);

        vstack((
            button(bind(move |rt| {
                let count = shown.rows.with(rt, Vec::len);
                let verb = if shown.open.get(rt) { "Hide" } else { "Show" };
                format!("{verb} Notes ({count})")
            }))
            .bg(tone(ui.scheme, |p| p.raised))
            .on_click(move |cx, _| {
                toggle.with(cx, |notes, _| notes.open = !notes.open);
            }),
            vstack((
                form,
                text(bind(move |rt| shown.status.get(rt)))
                    .text_size(sized(12.0))
                    .text_color(tone(ui.scheme, |p| p.muted)),
                list,
                accented(button("Stage selected notes"), ui.scheme)
                    .disabled(bind(move |rt| {
                        !shown
                            .rows
                            .with(rt, |rows| rows.iter().any(|row| row.selected))
                    }))
                    .on_click(move |cx, _| stage.stage(cx)),
            ))
            .items_stretch()
            .gap(6.0)
            .max_h(bind(move |rt| if shown.open.get(rt) { 480.0 } else { 0.0 }))
            .overflow_hidden()
            .hidden(bind(move |rt| !shown.open.get(rt))),
        ))
        .items_stretch()
        .gap(6.0)
        .shrink(0.0)
        .hidden(bind(move |rt| {
            ui.chrome.with(rt, |c| c.files.path.is_none()) && shown.rows.with(rt, Vec::is_empty)
        }))
    })
}

fn row(panel: Panel, item: Signal<Row>) -> impl View {
    let ui = panel.app.ui;
    let select = panel.clone();
    let edit = panel.clone();
    let id = move |cx: &mut Cx| item.with_untracked(cx, |row| row.id);
    let named = move |verb: &'static str| {
        bind(move |rt: &mut Runtime| item.with(rt, |row| format!("{verb} {}", row.cite)))
    };
    hstack((
        button(bind(move |rt| {
            item.with(rt, |row| if row.selected { "☑" } else { "☐" }.to_owned())
        }))
        .label(bind(move |rt| {
            item.with(rt, |row| {
                let verb = if row.selected { "Deselect" } else { "Select" };
                format!("{verb} {}", row.cite)
            })
        }))
        .bg(tone(ui.scheme, |p| p.raised))
        .on_click(move |cx, _| {
            let id = id(cx);
            select.with(cx, |notes, _| {
                if let Some(note) = notes.notes.iter_mut().find(|note| note.id == id) {
                    note.selected = !note.selected;
                }
            });
        }),
        text(bind(move |rt| {
            item.with(rt, |row| {
                let stale = if row.stale { " (stale)" } else { "" };
                format!("{} · {}{stale} · {}", row.number, row.cite, row.body)
            })
        }))
        .flex_1()
        .min_w(0.0)
        .truncate(),
        button("Edit")
            .label(named("Edit note"))
            .bg(tone(ui.scheme, |p| p.raised))
            .on_click(move |cx, _| {
                let id = id(cx);
                edit.with(cx, |notes, _| notes.edit(id));
            }),
        button("Remove")
            .label(named("Remove note"))
            .bg(tone(ui.scheme, |p| p.raised))
            .on_click(move |cx, _| {
                let id = id(cx);
                panel.with(cx, |notes, _| notes.remove(id));
            }),
    ))
    .items_center()
    .gap(8.0)
    .pb(2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "fn a() {\n    one();\n    two();\n    three();\n}\n";

    fn moved(before: &str, line: usize, after: &str) -> Option<usize> {
        let anchor = Lines::new(before).anchor(line)?;
        Lines::new(after).locate(&anchor)
    }

    #[test]
    fn follows_a_line_only_without_doubt() {
        assert_eq!(moved(TEXT, 2, TEXT), Some(2));
        assert_eq!(moved(TEXT, 2, &format!("// x\n// y\n{TEXT}")), Some(4));
        let above = TEXT.replace("    two", "    new();\n    two");
        assert_eq!(moved(TEXT, 2, &above), Some(3));
        assert_eq!(moved(TEXT, 2, &TEXT.replace("two", "2")), None);
        // A second copy makes the place ambiguous.
        assert_eq!(moved(TEXT, 2, &format!("{TEXT}{TEXT}")), None);
        // So does losing one of two copies.
        assert_eq!(moved(&format!("{TEXT}{TEXT}"), 2, TEXT), None);
    }

    #[test]
    fn a_final_break_is_not_a_line() {
        assert!(Lines::new(TEXT).anchor(5).is_none());
        assert!(Lines::new("").anchor(0).is_none());
    }
}
