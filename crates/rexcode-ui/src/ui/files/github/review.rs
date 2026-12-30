//! A read-only review of one pull request: Overview, Files, Activity and local notes.
//!
//! It is loaded on opening and on Refresh, off the UI thread. A load lives in
//! the scope of the `keyed` view that made it, so closing the review or loading
//! again drops an older result. All tabs stay mounted, so that each keeps its
//! place.
//!
//! Keys: 1 through 4 or Left and Right change tabs. Up, Down, Page Up, Page
//! Down, Home and End scroll. In Files, J and K change files and N and P change
//! hunks. R refreshes and Escape goes back.

mod notes;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use crownui::ext::{Key, NamedKey};
use crownui::prelude::*;

use super::super::super::markdown::mounted;
use super::super::super::set;
use super::super::super::theme::typography::{code_font, code_size, sized};
use super::super::super::theme::{self, Look, tone};
use super::data::{self, Block, Details, Line, LineKind, Loaded, Patch, Source};
use super::{POLL, Permit};

const ROW_HEIGHT: f32 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Overview,
    Files,
    Activity,
    Notes,
}

const TABS: [(Tab, &str); 4] = [
    (Tab::Overview, "Overview"),
    (Tab::Files, "Files"),
    (Tab::Activity, "Activity"),
    (Tab::Notes, "Notes"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileRow {
    path: String,
    label: Arc<str>,
}

#[derive(Clone, Copy)]
struct State {
    tab: Signal<Tab>,
    /// Bumped to load again.
    wanted: Signal<u64>,
    busy: Signal<bool>,
    note: Signal<String>,
    patch_note: Signal<String>,
    details: Signal<Option<Arc<Details>>>,
    patch: Signal<Option<Arc<Patch>>>,
    overview: Signal<Vec<Block>>,
    activity: Signal<Vec<Block>>,
    files: Signal<Vec<FileRow>>,
    chosen: Signal<Option<String>>,
    lines: Signal<Arc<[Line]>>,
    count: Signal<usize>,
    revision: Signal<u64>,
    overview_scroll: ScrollHandle,
    activity_scroll: ScrollHandle,
    diff_scroll: ScrollHandle,
}

/// What the review is of.
#[derive(Clone)]
pub(super) struct Target {
    pub number: u64,
    pub root: PathBuf,
    pub repo: Arc<str>,
    pub source: Source,
}

pub(super) fn view(
    scheme: Signal<Look>,
    target: Target,
    close: impl Fn(&mut Cx) + Clone + 'static,
) -> impl View {
    component(move |cx| {
        let state = State {
            tab: cx.signal(Tab::Overview),
            wanted: cx.signal(0),
            busy: cx.signal(true),
            note: cx.signal(format!("Loading #{}…", target.number)),
            patch_note: cx.signal("Loading diff…".to_owned()),
            details: cx.signal(None),
            patch: cx.signal(None),
            overview: cx.signal(Vec::new()),
            activity: cx.signal(Vec::new()),
            files: cx.signal(Vec::new()),
            chosen: cx.signal(None),
            lines: cx.signal(Arc::from([])),
            count: cx.signal(0),
            revision: cx.signal(0),
            overview_scroll: ScrollHandle::new(cx),
            activity_scroll: ScrollHandle::new(cx),
            diff_scroll: ScrollHandle::new(cx),
        };
        let back = close.clone();
        let header = hstack((
            button("Back to list")
                .bg(tone(scheme, |p| p.raised))
                .on_click(move |cx, _| back(cx)),
            button("Refresh review")
                .bg(tone(scheme, |p| p.raised))
                .disabled(bind(move |rt| state.busy.get(rt)))
                .on_click(move |cx, _| refresh(cx, state)),
            button("Copy link")
                .bg(tone(scheme, |p| p.raised))
                .disabled(bind(move |rt| state.details.with(rt, Option::is_none)))
                .on_click(move |cx, _| {
                    let url = state
                        .details
                        .with_untracked(cx, |d| d.as_ref().map(|d| d.url.clone()));
                    if let Some(url) = url {
                        cx.copy_to_clipboard(url);
                    }
                }),
        ))
        .gap(8.0);
        let title = text(bind(move |rt| {
            state.details.with(rt, |d| {
                d.as_ref().map_or_else(String::new, |d| d.title.clone())
            })
        }))
        .font_semibold()
        .truncate();

        let [a, b, c, d] = TABS.map(|(tab, label)| tab_button(scheme, state, tab, label));
        let body = vstack((
            header,
            title,
            hstack((a, b, c, d)).gap(4.0),
            note(scheme, state.note),
            vstack((
                pane(
                    state,
                    Tab::Overview,
                    blocks(scheme, state.overview, state.overview_scroll),
                ),
                pane(state, Tab::Files, files_tab(scheme, state)),
                pane(
                    state,
                    Tab::Activity,
                    blocks(scheme, state.activity, state.activity_scroll),
                ),
                pane(state, Tab::Notes, notes::view(scheme, state, &target)),
            ))
            .flex_1()
            .min_h(0.)
            .min_w(0.)
            .items_stretch(),
            loader(state, target.clone()),
        ))
        .items_stretch()
        .gap(6.0)
        .flex_1()
        .min_w(0.0)
        .min_h(0.0)
        .overflow_hidden()
        .role(Role::Group)
        .label("Pull request review")
        .focusable(true)
        .on_key_down(move |cx, event| {
            if !event.modifiers.is_empty() {
                return;
            }
            if event.key == Key::Named(NamedKey::Escape) {
                event.prevent_default();
                event.stop_propagation();
                close(cx);
            } else if key(cx, state, event.key) {
                event.prevent_default();
                event.stop_propagation();
            }
        });
        mounted(body, |cx, node| cx.request_focus(node))
            .flex_1()
            .min_w(0.0)
            .min_h(0.0)
    })
}

/// One tab's content, hidden rather than unmounted while another is shown.
fn pane(state: State, tab: Tab, content: impl View) -> impl View {
    vstack(content)
        .items_stretch()
        .absolute()
        .inset(0.)
        .min_w(0.0)
        .min_h(0.0)
        .overflow_hidden()
        .hidden(bind(move |rt| state.tab.get(rt) != tab))
}

fn tab_button(scheme: Signal<Look>, state: State, tab: Tab, label: &'static str) -> impl View {
    button(label)
        .bg(bind(move |rt| {
            let palette = theme::palette(scheme.get(rt));
            if state.tab.get(rt) == tab {
                palette.raised
            } else {
                palette.window
            }
        }))
        .on_click(move |cx, _| state.tab.set(cx, tab))
}

fn note(scheme: Signal<Look>, note: Signal<String>) -> impl View {
    text(bind(move |rt| note.get(rt)))
        .text_size(sized(12.0))
        .text_color(tone(scheme, |p| p.muted))
}

fn blocks(scheme: Signal<Look>, items: Signal<Vec<Block>>, scroll: ScrollHandle) -> impl View {
    variable_list(
        items,
        |block: &Block| block.index,
        ROW_HEIGHT,
        move |_, block| {
            vstack(
                text(bind(move |rt| block.with(rt, |b| b.text.to_string())))
                    .text_size(sized(13.0))
                    .text_color(bind(move |rt| {
                        let palette = theme::palette(scheme.get(rt));
                        if block.with(rt, |b| b.heading) {
                            palette.accent
                        } else {
                            palette.text
                        }
                    })),
            )
            .items_stretch()
            .pb(3.0)
        },
    )
    .scroll_handle(scroll)
    .flex_1()
    .min_h(0.0)
}

fn files_tab(scheme: Signal<Look>, state: State) -> impl View {
    let rows = variable_list(
        state.files,
        |row: &FileRow| row.path.clone(),
        32.0,
        move |_, row| {
            vstack(
                button(bind(move |rt| row.with(rt, |r| r.label.to_string())))
                    .justify_start()
                    .bg(bind(move |rt| {
                        let palette = theme::palette(scheme.get(rt));
                        let chosen = state.chosen.get(rt);
                        if row.with(rt, |r| chosen.as_ref() == Some(&r.path)) {
                            palette.raised
                        } else {
                            palette.window
                        }
                    }))
                    .on_click(move |cx, _| {
                        let path = row.with_untracked(cx, |r| r.path.clone());
                        choose(cx, state, Some(path));
                    }),
            )
            .items_stretch()
            .pb(2.0)
        },
    )
    .basis(240.0)
    .shrink(1.0)
    .min_w(0.0)
    .min_h(0.0);
    let diff = lazy_list(state.count, state.revision, ROW_HEIGHT, move |cx, index| {
        let line = state
            .lines
            .with_untracked(cx, |lines| lines.get(index).cloned());
        match line {
            Some(line) => line_row(scheme, line).boxed(),
            None => vstack(()).boxed(),
        }
    })
    .scroll_handle(state.diff_scroll)
    .flex_1()
    .min_h(0.0);
    vstack((
        note(scheme, state.patch_note),
        text(bind(move |rt| state.chosen.get(rt).unwrap_or_default()))
            .font_semibold()
            .truncate(),
        hstack((
            rows,
            vstack(diff)
                .items_stretch()
                .flex_1()
                .min_w(0.0)
                .min_h(0.0)
                .overflow_hidden(),
        ))
        .items_stretch()
        .gap(12.0)
        .flex_1()
        .min_h(0.0),
    ))
    .items_stretch()
    .gap(6.0)
    .flex_1()
    .min_h(0.0)
    .overflow_hidden()
}

fn line_row(scheme: Signal<Look>, line: Line) -> impl View {
    let number = |n: Option<u32>| n.map_or_else(String::new, |n| n.to_string());
    let kind = line.kind;
    hstack((
        text(format!("{:>5} {:>5}", number(line.old), number(line.new)))
            .modifier(code_font())
            .text_size(code_size())
            .text_color(tone(scheme, |p| p.muted))
            .shrink(0.0),
        text(line.text.to_string())
            .modifier(code_font())
            .text_size(code_size())
            .truncate()
            .min_w(0.0),
    ))
    .gap(8.0)
    .px(6.0)
    .overflow_hidden()
    .bg(bind(move |rt| {
        let look = scheme.get(rt);
        let dark = look.scheme == ColorScheme::Dark;
        let palette = theme::palette(look);
        match kind {
            LineKind::Added if dark => rgb(0x1d3326),
            LineKind::Added => rgb(0xe3f5e6),
            LineKind::Removed if dark => rgb(0x3d2226),
            LineKind::Removed => rgb(0xfce6e6),
            LineKind::Header | LineKind::Hunk => palette.raised,
            LineKind::Context => palette.surface,
        }
    }))
}

fn refresh(cx: &mut Cx, state: State) {
    if state.busy.with_untracked(cx, |busy| *busy) {
        return;
    }
    state.busy.set(cx, true);
    state.note.set(cx, "Refreshing…".to_owned());
    state
        .wanted
        .update(cx, |count| *count = count.wrapping_add(1));
}

fn loader(state: State, target: Target) -> impl View {
    keyed(
        move |rt| state.wanted.get(rt),
        move |cx, _| {
            start(cx, state, target.clone());
            vstack(()).display_none()
        },
    )
}

fn start(cx: &mut Cx, state: State, target: Target) {
    let Some(permit) = Permit::take() else {
        finish(cx, state, failed("Earlier requests are still running."));
        return;
    };
    let (sender, receiver) = mpsc::channel();
    // If the thread cannot start, the dropped sender reports it.
    let _ = thread::Builder::new()
        .name("project-review".into())
        .spawn(move || {
            let loaded = data::load(&target.source, &target.root, target.number, &target.repo);
            drop(permit);
            let _ = sender.send(loaded);
        });
    poll(cx, state, receiver);
}

fn poll(cx: &mut Cx, state: State, receiver: Receiver<Loaded>) {
    cx.spawn(
        async { tokio::time::sleep(POLL).await },
        move |cx, ()| match receiver.try_recv() {
            Ok(loaded) => finish(cx, state, loaded),
            Err(TryRecvError::Empty) => poll(cx, state, receiver),
            Err(TryRecvError::Disconnected) => finish(cx, state, failed("gh could not be run.")),
        },
    );
}

fn failed(error: &str) -> Loaded {
    Loaded {
        details: Err(error.to_owned()),
        patch: Err(error.to_owned()),
    }
}

/// Takes what loaded. A failure keeps what an earlier load showed.
fn finish(cx: &mut Cx, state: State, loaded: Loaded) {
    match loaded.details {
        Ok(details) => {
            set(cx, state.overview, details.overview.clone());
            set(cx, state.activity, details.activity.clone());
            state.details.set(cx, Some(Arc::new(details)));
            state.note.set(cx, String::new());
        }
        Err(error) => {
            let kept = state.details.with_untracked(cx, Option::is_some);
            state.note.set(cx, said(error, kept));
        }
    }
    match loaded.patch {
        Ok(patch) => {
            let note = if patch.truncated {
                "Only the start of this diff is shown."
            } else if patch.files.is_empty() {
                "No changes to show."
            } else {
                ""
            };
            state.patch_note.set(cx, note.to_owned());
            state.patch.set(cx, Some(Arc::new(patch)));
        }
        Err(error) => {
            let kept = state.patch.with_untracked(cx, Option::is_some);
            state.patch_note.set(cx, said(error, kept));
        }
    }
    list_files(cx, state);
    state.busy.set(cx, false);
}

fn said(error: String, kept: bool) -> String {
    if kept {
        format!("{error} Showing what was loaded before.")
    } else {
        error
    }
}

/// The files GitHub lists, then any only the diff names.
fn rows(details: Option<&Details>, patch: Option<&Patch>) -> Vec<FileRow> {
    let mut rows: Vec<FileRow> = details
        .iter()
        .flat_map(|d| &d.files)
        .map(|f| FileRow {
            path: f.path.clone(),
            label: format!("{} · +{} −{}", f.path, f.additions, f.deletions).into(),
        })
        .collect();
    let listed: std::collections::HashSet<&str> = details
        .iter()
        .flat_map(|d| &d.files)
        .map(|f| f.path.as_str())
        .collect();
    rows.extend(
        patch
            .iter()
            .flat_map(|p| &p.files)
            .filter(|f| !listed.contains(f.path.as_str()))
            .map(|f| FileRow {
                path: f.path.clone(),
                label: f.path.as_str().into(),
            }),
    );
    rows
}

fn list_files(cx: &mut Cx, state: State) {
    let details = state.details.with_untracked(cx, Clone::clone);
    let patch = state.patch.with_untracked(cx, Clone::clone);
    let files = rows(details.as_deref(), patch.as_deref());
    let chosen = state
        .chosen
        .with_untracked(cx, Clone::clone)
        .filter(|path| files.iter().any(|f| &f.path == path))
        .or_else(|| files.first().map(|f| f.path.clone()));
    if let Some(details) = details
        && details.changed > details.files.len() as u64
    {
        let listed = details.files.len();
        let note = format!(
            "GitHub listed {listed} of {} changed files.",
            details.changed
        );
        state.patch_note.update(cx, |said| {
            if !said.contains(&note) {
                *said = format!("{said} {note}").trim().to_owned();
            }
        });
    }
    set(cx, state.files, files);
    choose(cx, state, chosen);
}

/// Shows one file's diff. The same lines again keep their place.
fn choose(cx: &mut Cx, state: State, path: Option<String>) {
    let lines: Arc<[Line]> = state.patch.with_untracked(cx, |patch| {
        patch
            .iter()
            .flat_map(|p| &p.files)
            .find(|f| Some(&f.path) == path.as_ref())
            .map_or_else(|| Arc::from([]), |f| f.lines.clone())
    });
    let same_file = state.chosen.with_untracked(cx, |chosen| *chosen == path);
    let same_lines = state.lines.with_untracked(cx, |held| *held == lines);
    set(cx, state.chosen, path);
    if same_file && same_lines {
        return;
    }
    state.count.set(cx, lines.len());
    state.lines.set(cx, lines);
    state.revision.update(cx, |n| *n = n.wrapping_add(1));
    if !same_file {
        state.diff_scroll.offset().set(cx, Vector::ZERO);
    }
}

/// The file `step` rows from the chosen one, without wrapping.
fn neighbour(files: &[FileRow], chosen: Option<&str>, forward: bool) -> Option<String> {
    let at = files.iter().position(|f| Some(f.path.as_str()) == chosen)?;
    let next = if forward {
        at.checked_add(1)
    } else {
        at.checked_sub(1)
    }?;
    files.get(next).map(|f| f.path.clone())
}

/// The next hunk header after, or before, row `top`.
fn hunk(lines: &[Line], top: usize, forward: bool) -> Option<usize> {
    let is_hunk = |at: &usize| lines[*at].kind == LineKind::Hunk;
    if forward {
        (top.saturating_add(1)..lines.len()).find(is_hunk)
    } else {
        (0..top.min(lines.len())).rev().find(is_hunk)
    }
}

/// Acts on a key press, and says whether it was one of the review's.
fn key(cx: &mut Cx, state: State, key: Key) -> bool {
    let tab = state.tab.with_untracked(cx, |tab| *tab);
    let at = TABS.iter().position(|(t, _)| *t == tab).unwrap_or_default();
    let scroll = match tab {
        Tab::Overview | Tab::Notes => state.overview_scroll,
        Tab::Files => state.diff_scroll,
        Tab::Activity => state.activity_scroll,
    };
    let offset = scroll.offset().with_untracked(cx, |offset| *offset);
    let page = scroll.size().with_untracked(cx, |size| size.height);
    let to = |cx: &mut Cx, y: f32| scroll.scroll_to_offset(cx, Vector::new(offset.x, y));
    match key {
        Key::Character(number @ '1'..='4') => {
            let at = number as usize - '1' as usize;
            state.tab.set(cx, TABS[at].0);
        }
        Key::Named(NamedKey::ArrowLeft) => {
            state
                .tab
                .set(cx, TABS[(at + TABS.len() - 1) % TABS.len()].0);
        }
        Key::Named(NamedKey::ArrowRight) => {
            state.tab.set(cx, TABS[(at + 1) % TABS.len()].0);
        }
        Key::Character('r') => refresh(cx, state),
        _ if tab == Tab::Notes => return false,
        Key::Named(NamedKey::ArrowUp) => to(cx, offset.y - ROW_HEIGHT),
        Key::Named(NamedKey::ArrowDown) => to(cx, offset.y + ROW_HEIGHT),
        Key::Named(NamedKey::PageUp) => to(cx, offset.y - page),
        Key::Named(NamedKey::PageDown) => to(cx, offset.y + page),
        Key::Named(NamedKey::Home) => to(cx, 0.0),
        Key::Named(NamedKey::End) => to(cx, f32::MAX),
        Key::Character(c @ ('j' | 'k')) if tab == Tab::Files => {
            let chosen = state.chosen.with_untracked(cx, Clone::clone);
            let next = state
                .files
                .with_untracked(cx, |files| neighbour(files, chosen.as_deref(), c == 'j'));
            if let Some(next) = next {
                choose(cx, state, Some(next));
            }
        }
        Key::Character(c @ ('n' | 'p')) if tab == Tab::Files => {
            let top = (offset.y / ROW_HEIGHT).round().max(0.0) as usize;
            let next = state
                .lines
                .with_untracked(cx, |lines| hunk(lines, top, c == 'n'));
            if let Some(next) = next {
                scroll.scroll_to_index(cx, next);
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::Path;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use ::semantics::{Role, SemanticId, UiAction};
    use ::view::{TaskExecutor, TaskFuture, TaskId};
    use crownui::ext::Ui;

    use super::super::data::tests::{ANSWERS, fake};
    use super::*;

    struct Timers(mpsc::Sender<TaskId>);

    impl TaskExecutor for Timers {
        fn spawn(&mut self, id: TaskId, _future: TaskFuture) {
            let _ = self.0.send(id);
        }

        fn cancel(&mut self, _id: TaskId) {}
    }

    struct Mounted {
        ui: Ui,
        timers: Receiver<TaskId>,
        closed: Rc<Cell<bool>>,
        frames: u8,
    }

    impl Mounted {
        fn new(source: Source) -> Self {
            let closed = Rc::new(Cell::new(false));
            let close = Rc::clone(&closed);
            let target = Target {
                number: 7,
                root: Path::new(".").to_owned(),
                repo: Arc::from("github.com/o/r"),
                source,
            };
            let mut ui = Ui::new(component(move |cx| {
                let scheme = cx.signal(Look {
                    hide_emails: false,
                    scheme: ColorScheme::Light,
                    accent: None,
                    weight: Default::default(),
                });
                let close = Rc::clone(&close);
                view(scheme, target.clone(), move |_| close.set(true))
            }));
            let (sender, timers) = mpsc::channel();
            ui.set_task_executor(Box::new(Timers(sender)));
            Self {
                ui,
                timers,
                closed,
                frames: 0,
            }
        }

        fn nodes(&mut self) -> Vec<(SemanticId, Role, String)> {
            self.frames ^= 1;
            let size = 900.0 + f32::from(self.frames);
            self.ui.set_viewport(Size::new(size, size));
            let mut layout = ::view::LayoutState::new(taffy_layout::TaffyEngine::new());
            let mut text = ::view::TextCache::new(graphics::RecordingTextSystem);
            for _ in 0..3 {
                self.ui.update(Duration::from_millis(16));
                self.ui.layout(&mut layout, &mut text);
                let _ = self.ui.take_frame();
                text.finish_frame();
            }
            let tree = self.ui.semantic_tree();
            let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
            let mut found = Vec::new();
            while let Some(id) = stack.pop() {
                if let Some(node) = tree.get(id) {
                    if let Some(name) = &node.name {
                        found.push((id, node.role, name.clone()));
                    }
                    stack.extend(node.children.iter().rev().copied());
                }
            }
            found
        }

        fn shows(&mut self, text: &str) -> bool {
            self.nodes().iter().any(|(_, _, name)| name.contains(text))
        }

        fn find(&mut self, role: Role, name: &str) -> Option<SemanticId> {
            self.nodes()
                .into_iter()
                .find(|(_, r, n)| *r == role && n == name)
                .map(|(id, _, _)| id)
        }

        fn wait_for(&mut self, text: &str) -> Result<(), String> {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !self.shows(text) {
                if Instant::now() >= deadline {
                    return Err(format!("never showed {text}: {:?}", self.nodes()));
                }
                if let Ok(id) = self.timers.try_recv() {
                    self.ui.complete_task(id, Box::new(()));
                }
                thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        }

        fn click(&mut self, name: &str) -> Result<(), String> {
            let id = self
                .find(Role::Button, name)
                .ok_or_else(|| format!("no button {name}"))?;
            self.ui
                .perform(id, &UiAction::Click)
                .map_err(|e| format!("{e:?}"))
        }

        fn press(&mut self, key: &str) -> Result<(), String> {
            let id = self
                .find(Role::Group, "Pull request review")
                .ok_or("no review")?;
            self.ui
                .perform(id, &UiAction::Focus)
                .map_err(|e| format!("{e:?}"))?;
            let keybind = key.parse().map_err(|e| format!("{e:?}"))?;
            self.ui
                .perform(id, &UiAction::PressKey { keybind })
                .map_err(|e| format!("{e:?}"))
        }
    }

    #[test]
    fn moves_between_tabs_and_files_by_keyboard() -> Result<(), String> {
        let mut review = Mounted::new(fake(ANSWERS));
        review.wait_for("Checks: 1 of 3 passed, Tests failed")?;
        assert!(!review.shows("+new line"));
        review.press("2")?;
        review.wait_for("+new line")?;
        review.press("j")?;
        review.wait_for("+hello")?;
        assert!(!review.shows("+new line"));
        review.press("ArrowRight")?;
        review.wait_for("kim commented")?;
        review.press("4")?;
        let editor = review
            .find(Role::TextField, "Local review notes")
            .ok_or("no notes")?;
        review
            .ui
            .perform(
                editor,
                &UiAction::TypeText {
                    text: "Review file".into(),
                },
            )
            .map_err(|e| format!("{e:?}"))?;
        review.click("Add file name")?;
        review.click("Copy notes")?;
        let requests = review.ui.take_clipboard_requests();
        assert!(
            matches!(requests.as_slice(), [::view::ClipboardRequest::Copy(body)] if body == "Review file\nnew file.md: "),
            "{requests:?}"
        );
        review.click("Clear notes")?;
        review.click("Confirm clear")?;
        assert!(review.shows("Clear notes"));
        assert!(
            !review
                .ui
                .semantic_tree()
                .to_string()
                .contains("Review file")
        );
        assert!(!review.closed.get());
        review.press("Escape")?;
        assert!(review.closed.get());
        Ok(())
    }

    #[test]
    fn says_why_a_load_failed() -> Result<(), String> {
        let mut review = Mounted::new(fake("echo 'gh auth login' >&2; exit 4"));
        review.wait_for("gh is not signed in")?;
        review.press("4")?;
        assert!(review.shows("Load the pull request"));
        assert!(review.find(Role::TextField, "Local review notes").is_none());
        Ok(())
    }

    #[test]
    fn steps_over_files_and_hunks() {
        let row = |path: &str| FileRow {
            path: path.into(),
            label: path.into(),
        };
        let files = [row("a"), row("b")];
        assert_eq!(neighbour(&files, Some("a"), true), Some("b".into()));
        assert_eq!(neighbour(&files, Some("a"), false), None);
        assert_eq!(neighbour(&files, Some("b"), true), None);
        let line = |kind| Line {
            kind,
            old: None,
            new: None,
            text: "".into(),
        };
        let lines = [LineKind::Hunk, LineKind::Added, LineKind::Hunk].map(line);
        assert_eq!(hunk(&lines, 0, true), Some(2));
        assert_eq!(hunk(&lines, 2, false), Some(0));
        assert_eq!(hunk(&lines, 2, true), None);
    }
}
