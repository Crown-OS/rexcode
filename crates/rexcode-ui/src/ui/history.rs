//! Back and Forward through the places the window has shown, and a tab for each
//! chat opened. [`Navigation`] is plain state; [`bar`] draws it.
//!
//! Places are recorded from what is published, so every way of getting
//! somewhere counts, whether it starts here, in the sidebar or elsewhere.
//!
//! The tabs, their order, the selected chat, the panes beside it and whether
//! Chats was showing outlive the window, through [`SavedTabs`]. Back and
//! Forward do not.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crownui::ext::{Key, Keybind, Modifiers, NamedKey};
use crownui::kit::{context_menu_at, icons, menu_item};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::theme::{self, tone};
use super::{App, set, workspace};
use crate::Controller;
use crate::index::{Index, Session};
use crate::model::Screen;

/// How long closing the window waits for the tabs to be written.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

enum Message {
    Save(Session),
    Flush(Sender<()>),
}

/// One thread that writes the session away from the UI thread. Sessions queued
/// during a write are coalesced into the latest. Dropping it writes what is left.
struct Writer {
    jobs: Option<Sender<Message>>,
    thread: Option<JoinHandle<()>>,
}

impl Writer {
    fn start(index: Index) -> std::io::Result<Self> {
        let (jobs, queue) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("chat-tabs".into())
            .spawn(move || {
                while let Ok(first) = queue.recv() {
                    let mut latest = None;
                    let mut waiting = Vec::new();
                    for message in std::iter::once(first).chain(queue.try_iter()) {
                        match message {
                            Message::Save(session) => latest = Some(session),
                            Message::Flush(done) => waiting.push(done),
                        }
                    }
                    if let Some(session) = latest {
                        // A lost tab layout is not worth interrupting anyone;
                        // the next change writes all of it again.
                        let _ = index.save_session(&session);
                    }
                    for done in waiting {
                        let _ = done.send(());
                    }
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            thread: Some(thread),
        })
    }

    fn send(&self, message: Message) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(message);
        }
    }

    fn flush(&self) {
        let (done, finished) = mpsc::channel();
        self.send(Message::Flush(done));
        let _ = finished.recv_timeout(FLUSH_TIMEOUT);
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Default)]
struct Saving {
    writer: Option<Writer>,
    /// Restored tabs not yet shown. Nothing is saved until they are.
    restored: Option<Vec<ConversationId>>,
    /// What was last read or queued.
    last: Option<Session>,
}

/// The session kept beside the chat list.
#[derive(Clone, Default)]
pub(super) struct SavedTabs(Rc<RefCell<Saving>>);

impl SavedTabs {
    /// Selects the saved chat, reopens the panes beside it and holds the saved
    /// tabs for the bar. Shows Chats if the window was left there, unless the
    /// chat it showed is no longer available; otherwise the screen is kept.
    /// Chats that are gone or archived are left out. Leave damaged state
    /// untouched for recovery.
    pub(super) fn restore(&self, controller: &mut Controller) {
        let Some(index) = controller.index().cloned() else {
            return;
        };
        let Ok(last) = index.load_session() else {
            return;
        };
        let mut tabs = Vec::new();
        if let Some(session) = &last {
            let model = controller.model();
            let mut seen = HashSet::new();
            tabs.extend(
                session
                    .tabs
                    .iter()
                    .copied()
                    .filter(|id| model.conversation(*id).is_some() && seen.insert(*id)),
            );
            // A chat since removed or archived leaves the default selection.
            let available = session.active.is_none_or(|id| {
                controller.model().conversation(id).is_some()
                    && !controller.archived().contains(&id)
            });
            if available {
                replace(controller, session.active);
            }
            // The model turns down unknown, repeated, selected and excess chats.
            let screen = controller.model().screen;
            for &id in &session.beside {
                if !controller.archived().contains(&id) {
                    controller.open_beside(id);
                }
            }
            let screen = if session.on_chats && available {
                Screen::Chats
            } else {
                screen
            };
            if controller.model().screen != screen {
                controller.show(screen);
            }
        }
        *self.0.borrow_mut() = Saving {
            writer: Writer::start(index).ok(),
            restored: Some(tabs),
            last,
        };
    }

    fn take_restored(&self) -> Option<Vec<ConversationId>> {
        self.0.borrow_mut().restored.take()
    }

    /// Records a change of panes, which may redraw nothing the bar would notice.
    pub(super) fn save_panes(&self, active: Option<ConversationId>, beside: &[ConversationId]) {
        let (tabs, on_chats) = match &self.0.borrow().last {
            Some(last) if last.beside != beside => (last.tabs.clone(), last.on_chats),
            _ => return,
        };
        self.save(&tabs, active, beside, on_chats);
    }

    fn save(
        &self,
        tabs: &[ConversationId],
        active: Option<ConversationId>,
        beside: &[ConversationId],
        on_chats: bool,
    ) {
        let saving = &mut *self.0.borrow_mut();
        let Some(writer) = &saving.writer else {
            return;
        };
        let unchanged = saving.last.as_ref().is_some_and(|last| {
            last.active == active
                && last.tabs == tabs
                && last.beside == beside
                && last.on_chats == on_chats
        });
        if saving.restored.is_some() || unchanged {
            return;
        }
        let session = Session {
            tabs: tabs.to_vec(),
            active,
            beside: beside.to_vec(),
            on_chats,
        };
        saving.last = Some(session.clone());
        writer.send(Message::Save(session));
    }

    fn flush(&self) {
        if let Some(writer) = &self.0.borrow().writer {
            writer.flush();
        }
    }
}

/// A place Back and Forward can return to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Dashboard,
    Files,
    Terminal,
    Mcp,
    Chat(Option<ConversationId>),
}

impl Route {
    fn of(screen: Screen, selected: Option<ConversationId>) -> Self {
        match screen {
            Screen::Dashboard => Self::Dashboard,
            Screen::Files => Self::Files,
            Screen::Terminal => Self::Terminal,
            Screen::Mcp => Self::Mcp,
            Screen::Chats => Self::Chat(selected),
        }
    }

    fn chat(self) -> Option<ConversationId> {
        match self {
            Self::Chat(id) => id,
            Self::Dashboard | Self::Files | Self::Terminal | Self::Mcp => None,
        }
    }
}

/// Which tabs to close, relative to the one chosen.
#[derive(Clone, Copy, Debug)]
enum Close {
    This,
    Others,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Previous,
    Next,
    First,
    Last,
}

#[derive(Debug, Default)]
struct Navigation {
    /// Unbounded, so Back always reaches where the window started.
    history: Vec<Route>,
    /// The entry showing. Zero while `history` is empty.
    cursor: usize,
    tabs: Vec<ConversationId>,
    /// How many chats existed when last checked, to notice a removal.
    known: usize,
}

impl Navigation {
    /// Records that `route` is showing. Going somewhere new drops what was
    /// ahead; showing the current entry again, as Back does, changes nothing.
    fn visit(&mut self, route: Route) {
        if let Some(id) = route.chat()
            && !self.tabs.contains(&id)
        {
            self.tabs.push(id);
        }
        if self.history.get(self.cursor) != Some(&route) {
            self.history.truncate(self.cursor + 1);
            self.history.push(route);
            self.cursor = self.history.len() - 1;
        }
    }

    fn can_back(&self) -> bool {
        self.cursor > 0
    }

    fn can_forward(&self) -> bool {
        self.cursor + 1 < self.history.len()
    }

    fn back(&mut self) -> Option<Route> {
        self.cursor = self.cursor.checked_sub(1)?;
        self.history.get(self.cursor).copied()
    }

    fn forward(&mut self) -> Option<Route> {
        let route = self.history.get(self.cursor + 1).copied()?;
        self.cursor += 1;
        Some(route)
    }

    /// Closes tabs. If the selected chat's tab was among them, returns what
    /// to select in its place: `Some(None)` when no tab is left.
    fn close(
        &mut self,
        how: Close,
        id: ConversationId,
        selected: Option<ConversationId>,
    ) -> Option<Option<ConversationId>> {
        let at = self.tabs.iter().position(|tab| *tab == id)?;
        let had_selected = selected.is_some_and(|chat| self.tabs.contains(&chat));
        match how {
            Close::This => {
                self.tabs.remove(at);
            }
            Close::Others => {
                self.tabs.clear();
                self.tabs.push(id);
            }
            Close::Left => {
                self.tabs.drain(..at);
            }
            Close::Right => self.tabs.truncate(at + 1),
        }
        if !had_selected || selected.is_some_and(|chat| self.tabs.contains(&chat)) {
            return None;
        }
        Some(match how {
            // The neighbor on the right, or else on the left.
            Close::This => self.tabs.get(at).or_else(|| self.tabs.last()).copied(),
            Close::Others | Close::Left | Close::Right => Some(id),
        })
    }

    /// The tab a key press goes to. Previous and Next wrap around.
    fn step(&self, step: Step, selected: Option<ConversationId>) -> Option<ConversationId> {
        let last = self.tabs.len().checked_sub(1)?;
        let at = selected.and_then(|id| self.tabs.iter().position(|tab| *tab == id));
        let next = match (step, at) {
            (Step::First, _) | (Step::Next, None) => 0,
            (Step::Last, _) | (Step::Previous, None) => last,
            (Step::Next, Some(at)) => (at + 1) % (last + 1),
            (Step::Previous, Some(at)) => at.checked_sub(1).unwrap_or(last),
        };
        self.tabs.get(next).copied()
    }

    /// Forgets chats that no longer exist, so that going back cannot revive a
    /// discarded one.
    fn sync(&mut self, chats: &[ConversationId]) {
        let removed = chats.len() < self.known;
        self.known = chats.len();
        if !removed {
            return;
        }
        let chats: HashSet<_> = chats.iter().copied().collect();
        self.tabs.retain(|id| chats.contains(id));
        let cursor = self.cursor;
        let mut kept: Vec<Route> = Vec::with_capacity(self.history.len());
        let mut new_cursor = 0;
        for (index, route) in self.history.drain(..).enumerate() {
            let gone = route.chat().is_some_and(|id| !chats.contains(&id));
            // Removing an entry can leave the same place twice in a row.
            if !gone && kept.last() != Some(&route) {
                kept.push(route);
            }
            if index == cursor {
                new_cursor = kept.len().saturating_sub(1);
            }
        }
        self.history = kept;
        self.cursor = new_cursor;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TabItem {
    id: ConversationId,
    title: String,
    status: &'static str,
    selected: bool,
}

#[derive(Clone)]
struct Bar {
    app: App,
    state: Store<Navigation>,
    back: Signal<bool>,
    forward: Signal<bool>,
    tabs: Signal<Vec<TabItem>>,
}

impl Bar {
    /// Puts the tabs from before the restart in place, once.
    fn adopt(&self, runtime: &mut Runtime) {
        if let Some(tabs) = self.app.saved_tabs.take_restored() {
            // What showed before the restore was never a place the user went.
            self.state.update(runtime, |n| {
                n.tabs = tabs;
                n.history.clear();
                n.cursor = 0;
            });
        }
    }

    /// Copies the navigation state to what is drawn, and saves it.
    fn refresh(&self, runtime: &mut Runtime) {
        let ui = self.app.ui;
        let shown = ui
            .chrome
            .with_untracked(runtime, |c| Route::of(c.screen, c.selected).chat());
        let (back, forward, ids) = self
            .state
            .with(runtime, |n| (n.can_back(), n.can_forward(), n.tabs.clone()));
        // Asked of the model: the published chrome can lag behind the chats.
        if let Ok(controller) = self.app.controller.try_borrow()
            && let Some(controller) = controller.as_ref()
        {
            let model = controller.model();
            self.app.saved_tabs.save(
                &ids,
                model.selected(),
                model.beside(),
                model.screen == Screen::Chats,
            );
        }
        let tabs: Vec<TabItem> = ui.chats.with_untracked(runtime, |chats| {
            let by_id: HashMap<_, _> = chats.iter().map(|chat| (chat.id, chat)).collect();
            ids.iter()
                .filter_map(|id| by_id.get(id))
                .map(|chat| TabItem {
                    id: chat.id,
                    title: chat.title.clone(),
                    status: chat.status,
                    selected: shown == Some(chat.id),
                })
                .collect()
        });
        set(runtime, self.back, back);
        set(runtime, self.forward, forward);
        set(runtime, self.tabs, tabs);
    }

    fn travel(&self, cx: &mut Cx, direction: fn(&mut Navigation) -> Option<Route>) {
        let Some(route) = self.state.update(cx, direction) else {
            return;
        };
        self.app.act(cx, |controller| match route {
            Route::Dashboard => controller.show(Screen::Dashboard),
            Route::Files => controller.show(Screen::Files),
            Route::Terminal => controller.show(Screen::Terminal),
            Route::Mcp => controller.show(Screen::Mcp),
            Route::Chat(Some(id)) => controller.open(id),
            Route::Chat(None) => {
                controller.deselect();
                controller.show(Screen::Chats);
            }
        });
        self.refresh(cx);
    }

    fn close(&self, cx: &mut Cx, how: Close, id: ConversationId) {
        let selected = self.app.ui.chrome.with_untracked(cx, |c| c.selected);
        let replacement = self.state.update(cx, |n| n.close(how, id, selected));
        if let Some(next) = replacement {
            self.app.act(cx, |controller| replace(controller, next));
        }
        self.refresh(cx);
    }

    fn step(&self, cx: &mut Cx, step: Step) {
        let shown = self
            .app
            .ui
            .chrome
            .with_untracked(cx, |c| Route::of(c.screen, c.selected).chat());
        if let Some(id) = self.state.with(cx, |n| n.step(step, shown)) {
            self.app.act(cx, |controller| controller.open(id));
        }
    }
}

/// Selects `next` after the selected chat's tab closed, staying on the screen
/// that is showing.
fn replace(controller: &mut Controller, next: Option<ConversationId>) {
    let screen = controller.model().screen;
    match next {
        Some(id) => {
            controller.close_beside(id);
            controller.open(id);
            if screen != Screen::Chats {
                controller.show(screen);
            }
        }
        None => controller.deselect(),
    }
}

/// The Back and Forward buttons and the tab strip, for the window's header.
pub(super) fn bar(app: App) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let bar = Bar {
            state: cx.store(Navigation::default()),
            back: cx.signal(false),
            forward: cx.signal(false),
            tabs: cx.signal(Vec::new()),
            app,
        };
        let saved = bar.app.saved_tabs.clone();
        cx.on_close_requested(move |_, _| saved.flush());
        // Titles, statuses and removals. The chats are published before the
        // chrome, so this must not record a route.
        let listed = bar.clone();
        cx.effect(move |runtime| {
            let ids: Vec<_> = ui
                .chats
                .with(runtime, |chats| chats.iter().map(|chat| chat.id).collect());
            listed.adopt(runtime);
            listed.state.update(runtime, |n| n.sync(&ids));
            listed.refresh(runtime);
        });
        let routed = bar.clone();
        cx.effect(move |runtime| {
            let route = ui.chrome.with(runtime, |c| Route::of(c.screen, c.selected));
            let exists = route.chat().is_none_or(|id| {
                ui.chats
                    .with_untracked(runtime, |chats| chats.iter().any(|chat| chat.id == id))
            });
            if exists {
                routed.adopt(runtime);
                routed.state.update(runtime, |n| n.visit(route));
                routed.refresh(runtime);
            }
        });
        view(cx, bar)
    })
}

fn view(cx: &mut Cx, bar: Bar) -> impl View + use<> {
    let scheme = bar.app.ui.scheme;
    let compact = bar.app.ui.workspace;
    let pointer = cx.signal(Point::ZERO);
    let menu = cx.signal(None::<Point>);
    let target = cx.store(None::<ConversationId>);

    let strip = for_each(bar.tabs, tab_key, {
        let bar = bar.clone();
        move |_, item| tab(bar.clone(), item, pointer, menu, target)
    })
    .flex_row()
    .items_center()
    .gap(4.0)
    .min_w(0.0)
    .role(Role::TabList)
    .label("Open chats")
    .ml(bind(move |rt| {
        if compact && !bar.tabs.with(rt, Vec::is_empty) {
            workspace::BAR_GROUP_GAP
        } else {
            0.0
        }
    }));

    let choices = {
        let bar = bar.clone();
        move || {
            let choice = |label: &'static str, how: Close| {
                let bar = bar.clone();
                menu_item(label).on_click(move |cx, _| {
                    if let Some(id) = target.with(cx, |id| *id) {
                        bar.close(cx, how, id);
                    }
                })
            };
            (
                choice("Close Tab", Close::This),
                choice("Close Other Tabs", Close::Others),
                choice("Close Tabs to the Left", Close::Left),
                choice("Close Tabs to the Right", Close::Right),
            )
        }
    };

    let (back, forward, tabs) = (bar.back, bar.forward, bar.tabs);
    let previous = bar.clone();
    let next = bar.clone();
    let alt = Modifiers {
        alt_key: true,
        ..Modifiers::NONE
    };
    let control = Modifiers {
        ctrl_key: true,
        ..Modifiers::NONE
    };
    let control_shift = Modifiers {
        shift_key: true,
        ..control
    };

    hstack((
        control_button("←", "Back", scheme, compact)
            .shortcut(keybind(NamedKey::ArrowLeft, alt))
            .disabled(bind(move |rt| !back.get(rt)))
            .on_click({
                let bar = bar.clone();
                move |cx, _| bar.travel(cx, Navigation::back)
            }),
        control_button("→", "Forward", scheme, compact)
            .shortcut(keybind(NamedKey::ArrowRight, alt))
            .disabled(bind(move |rt| !forward.get(rt)))
            .on_click({
                let bar = bar.clone();
                move |cx, _| bar.travel(cx, Navigation::forward)
            }),
        control_button("‹", "Previous tab", scheme, compact)
            .shortcut(keybind(NamedKey::Tab, control_shift))
            .disabled(bind(move |rt| tabs.with(rt, Vec::is_empty)))
            .on_click(move |cx, _| previous.step(cx, Step::Previous)),
        control_button("›", "Next tab", scheme, compact)
            .shortcut(keybind(NamedKey::Tab, control))
            .disabled(bind(move |rt| tabs.with(rt, Vec::is_empty)))
            .on_click(move |cx, _| next.step(cx, Step::Next)),
        strip,
        context_menu_at(menu, choices),
    ))
    .items_center()
    .pl(if compact {
        workspace::BAR_GROUP_GAP
    } else {
        0.0
    })
    .pr(if compact {
        workspace::BAR_GROUP_GAP
    } else {
        0.0
    })
    .gap(if compact { 0.0 } else { 4.0 })
    .min_w(0.0)
}

fn keybind(key: NamedKey, modifiers: Modifiers) -> Keybind {
    Keybind {
        key: Key::Named(key),
        modifiers,
    }
}

fn control_button(
    symbol: &'static str,
    name: &'static str,
    scheme: Signal<crate::ui::theme::Look>,
    compact: bool,
) -> Element<impl crownui::ext::Kind> {
    let skip = compact && matches!(symbol, "‹" | "›");
    let icon = if symbol == "←" {
        icons::ARROW_LEFT
    } else {
        icons::ARROW_RIGHT
    };
    workspace::bar_button(icon, 21.0, (!compact || skip).then_some(symbol))
        .ml(if compact && symbol == "→" {
            workspace::BAR_GAP
        } else {
            0.0
        })
        .w(if skip { 0.0 } else { workspace::BAR_CONTROL })
        .h(if compact {
            workspace::BAR_CONTROL
        } else {
            26.0
        })
        .hidden(skip)
        .label(name)
        .shrink(0.0)
        .bg(tone(
            scheme,
            if compact { |p| p.window } else { |p| p.raised },
        ))
        .when_disabled(|style| style.opacity(0.45))
}

fn tab_key(item: &TabItem) -> ConversationId {
    item.id
}

fn tab(
    bar: Bar,
    item: Signal<TabItem>,
    pointer: Signal<Point>,
    menu: Signal<Option<Point>>,
    target: Store<Option<ConversationId>>,
) -> impl View {
    let scheme = bar.app.ui.scheme;
    // A row keeps its key, so the chat of a tab never changes.
    let title = bind(move |rt| item.with(rt, |i| i.title.clone()));
    let open = bar.clone();
    let keys = bar.clone();
    hstack((
        button(title)
            .role(Role::Tab)
            .label(bind(move |rt| {
                item.with(rt, |i| format!("Tab: {}", i.title))
            }))
            .value(bind(move |rt| {
                item.with(rt, |i| match (i.selected, i.status) {
                    (true, "") => "selected".to_owned(),
                    (true, status) => format!("selected, {status}"),
                    (false, status) => status.to_owned(),
                })
            }))
            .truncate()
            .min_w(0.0)
            .bg(bind(move |rt| {
                let palette = theme::palette(scheme.get(rt));
                if item.with(rt, |i| i.selected) {
                    palette.raised
                } else {
                    palette.window
                }
            }))
            .on_click(move |cx, _| {
                let id = item.with_untracked(cx, |i| i.id);
                open.app.act(cx, |controller| controller.open(id));
            })
            .on_key_down(move |cx, event| {
                if event.modifiers != Modifiers::NONE {
                    return;
                }
                let step = match event.key {
                    Key::Named(NamedKey::ArrowLeft) => Step::Previous,
                    Key::Named(NamedKey::ArrowRight) => Step::Next,
                    Key::Named(NamedKey::Home) => Step::First,
                    Key::Named(NamedKey::End) => Step::Last,
                    Key::Named(NamedKey::Delete) => {
                        let id = item.with_untracked(cx, |i| i.id);
                        keys.close(cx, Close::This, id);
                        event.prevent_default();
                        return;
                    }
                    _ => return,
                };
                keys.step(cx, step);
                event.prevent_default();
            }),
        // Only the shown chat's close button takes Ctrl+W.
        keyed(
            move |rt| item.with(rt, |i| i.selected),
            move |_, selected| {
                let bar = bar.clone();
                let close = button("×")
                    .label(bind(move |rt| {
                        item.with(rt, |i| format!("Close tab: {}", i.title))
                    }))
                    .bg(tone(scheme, |p| p.window))
                    .on_click(move |cx, _| {
                        let id = item.with_untracked(cx, |i| i.id);
                        bar.close(cx, Close::This, id);
                    });
                if selected {
                    let control = Modifiers {
                        ctrl_key: true,
                        ..Modifiers::NONE
                    };
                    close
                        .shortcut(Keybind {
                            key: Key::Character('w'),
                            modifiers: control,
                        })
                        .boxed()
                } else {
                    close.boxed()
                }
            },
        )
        .shrink(0.0),
    ))
    .items_center()
    .min_w(0.0)
    .max_w(220.0)
    .on_pointer_down(move |cx, event| pointer.set(cx, event.position))
    .on_context_menu(move |cx, event| {
        event.stop_propagation();
        let id = item.with_untracked(cx, |i| i.id);
        target.update(cx, |target| *target = Some(id));
        let at = pointer.with_untracked(cx, |at| *at);
        menu.set(cx, Some(at));
    })
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use anyhow::{Context, anyhow, bail};
    use crownui::ext::Ui;
    use rexcode_protocol::{
        Event, EventEnvelope, PROTOCOL_VERSION, Replay, Request, Response, Sequence,
    };
    use semantics::{Role, SemanticId, UiAction};
    use view::{TaskExecutor, TaskFuture, TaskId};

    use super::*;
    use crate::worker::Transport;

    fn chats() -> anyhow::Result<[ConversationId; 4]> {
        let id = |last: char| -> Result<ConversationId, _> {
            format!("0000000000000000000000000000000{last}").parse()
        };
        Ok([id('1')?, id('2')?, id('3')?, id('4')?])
    }

    fn opened(ids: &[ConversationId]) -> Navigation {
        let mut navigation = Navigation::default();
        for id in ids {
            navigation.visit(Route::Chat(Some(*id)));
        }
        navigation
    }

    #[test]
    fn back_reaches_the_start_after_more_than_a_hundred_moves() -> anyhow::Result<()> {
        let [a, b, ..] = chats()?;
        let mut navigation = Navigation::default();
        navigation.visit(Route::Dashboard);
        let paths: Vec<_> = (0..120)
            .map(|i| Route::Chat(Some(if i % 2 == 0 { a } else { b })))
            .collect();
        for route in &paths {
            navigation.visit(*route);
        }
        for route in paths.iter().rev().skip(1) {
            assert_eq!(navigation.back(), Some(*route));
            // Showing what Back went to records nothing.
            navigation.visit(*route);
        }
        assert_eq!(navigation.back(), Some(Route::Dashboard));
        assert_eq!(navigation.back(), None);
        assert_eq!(navigation.forward(), Some(paths[0]));
        Ok(())
    }

    #[test]
    fn going_somewhere_new_drops_what_was_ahead() {
        let mut navigation = Navigation::default();
        navigation.visit(Route::Dashboard);
        navigation.visit(Route::Files);
        assert_eq!(navigation.back(), Some(Route::Dashboard));
        navigation.visit(Route::Chat(None));
        assert!(!navigation.can_forward());
        assert_eq!(navigation.back(), Some(Route::Dashboard));
    }

    #[test]
    fn closing_selects_a_neighbor_only_when_the_selection_closed() -> anyhow::Result<()> {
        let [a, b, c, d] = chats()?;
        let mut navigation = opened(&[a, b, c, d]);
        assert_eq!(navigation.close(Close::This, b, Some(d)), None);
        assert_eq!(navigation.tabs, [a, c, d]);
        assert_eq!(navigation.close(Close::This, c, Some(c)), Some(Some(d)));
        assert_eq!(navigation.close(Close::This, d, Some(d)), Some(Some(a)));
        assert_eq!(navigation.close(Close::This, a, Some(a)), Some(None));
        assert!(navigation.tabs.is_empty());
        Ok(())
    }

    #[test]
    fn close_others_left_and_right() -> anyhow::Result<()> {
        let [a, b, c, d] = chats()?;
        let mut navigation = opened(&[a, b, c, d]);
        assert_eq!(navigation.close(Close::Left, c, Some(d)), None);
        assert_eq!(navigation.tabs, [c, d]);
        assert_eq!(navigation.close(Close::Right, c, Some(d)), Some(Some(c)));
        assert_eq!(navigation.tabs, [c]);
        let mut navigation = opened(&[a, b, c, d]);
        assert_eq!(navigation.close(Close::Others, b, Some(d)), Some(Some(b)));
        assert_eq!(navigation.tabs, [b]);
        Ok(())
    }

    #[test]
    fn stepping_wraps_and_jumps_to_the_ends() -> anyhow::Result<()> {
        let [a, b, c, d] = chats()?;
        let navigation = opened(&[a, b, c]);
        assert_eq!(navigation.step(Step::Next, Some(c)), Some(a));
        assert_eq!(navigation.step(Step::Previous, Some(a)), Some(c));
        assert_eq!(navigation.step(Step::First, Some(b)), Some(a));
        assert_eq!(navigation.step(Step::Last, Some(b)), Some(c));
        assert_eq!(navigation.step(Step::Next, Some(d)), Some(a));
        assert_eq!(Navigation::default().step(Step::Next, None), None);
        Ok(())
    }

    /// Titles each chat after the last digit of its ID.
    struct Daemon;

    impl Transport for Daemon {
        fn send(&self, request: &Request) -> anyhow::Result<Response> {
            let Request::Subscribe {
                conversation,
                after,
                ..
            } = request
            else {
                bail!("read only")
            };
            let title = conversation.to_string();
            let event = EventEnvelope {
                version: PROTOCOL_VERSION,
                conversation: *conversation,
                sequence: Sequence(1),
                event: Event::ConversationCreated {
                    title: format!("Chat {}", &title[title.len() - 1..]),
                },
            };
            let events = if *after < event.sequence {
                vec![event]
            } else {
                Vec::new()
            };
            Ok(Response::Replay(Replay::Events(events)))
        }
    }

    struct Timers(mpsc::Sender<TaskId>);

    impl TaskExecutor for Timers {
        fn spawn(&mut self, id: TaskId, _future: TaskFuture) {
            let _ = self.0.send(id);
        }

        fn cancel(&mut self, _id: TaskId) {}
    }

    struct Window {
        ui: Ui,
        timers: mpsc::Receiver<TaskId>,
        frames: u8,
    }

    impl Window {
        /// Launches on `index` and waits until the chats have their titles.
        fn launch(index: Index) -> anyhow::Result<Self> {
            let mut ui = Ui::new(crate::ui::root_with_preferences(
                move || Controller::new(Daemon, index, None),
                crate::ui::Store::in_memory(),
            ));
            let (sender, timers) = mpsc::channel();
            ui.set_task_executor(Box::new(Timers(sender)));
            let mut window = Self {
                ui,
                timers,
                frames: 0,
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let id = window.timers.try_recv()?;
                window.ui.complete_task(id, Box::new(()));
                let titled = window
                    .nodes()
                    .iter()
                    .filter(|(_, _, name, _)| name.starts_with("Archive Chat "))
                    .count();
                if titled == 3 {
                    return Ok(window);
                }
                anyhow::ensure!(Instant::now() < deadline, "chats never loaded");
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn nodes(&mut self) -> Vec<(SemanticId, Role, String, String)> {
            // Without frames, a resize is what marks the semantic tree stale.
            self.frames ^= 1;
            let size = 900.0 + f32::from(self.frames);
            self.ui.set_viewport(Size::new(size, size));
            let tree = self.ui.semantic_tree();
            let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
            let mut found = Vec::new();
            while let Some(id) = stack.pop() {
                if let Some(node) = tree.get(id) {
                    if let Some(name) = &node.name {
                        let value = node.value.clone().unwrap_or_default();
                        found.push((id, node.role, name.clone(), value));
                    }
                    stack.extend(node.children.iter().rev().copied());
                }
            }
            found
        }

        /// The tab names in order, and the one marked selected.
        fn tabs(&mut self) -> (Vec<String>, Option<String>) {
            let mut names = Vec::new();
            let mut selected = None;
            for (_, role, name, value) in self.nodes() {
                if role == Role::Tab {
                    if value.contains("selected") {
                        selected = Some(name.clone());
                    }
                    names.push(name);
                }
            }
            (names, selected)
        }

        fn button(&mut self, button: &str) -> anyhow::Result<SemanticId> {
            self.nodes()
                .into_iter()
                .find(|(_, role, name, _)| *role == Role::Button && name == button)
                .map(|(id, ..)| id)
                .with_context(|| format!("no {button}"))
        }

        fn click(&mut self, button: &str) -> anyhow::Result<()> {
            let id = self.button(button)?;
            self.ui.perform(id, &UiAction::Click)?;
            Ok(())
        }

        /// Presses a window shortcut. `button` is only where it is sent from.
        fn press(&mut self, button: &str, keys: &str) -> anyhow::Result<()> {
            let id = self.button(button)?;
            let keybind = keys.parse().map_err(|error| anyhow!("{error:?}"))?;
            self.ui.perform(id, &UiAction::PressKey { keybind })?;
            Ok(())
        }
    }

    #[test]
    fn tab_order_and_active_chat_survive_restarts() -> anyhow::Result<()> {
        let [a, b, c, gone] = chats()?;
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        index.save(&[a, b, c])?;
        index.save_session(&Session {
            tabs: vec![c, gone, a, b, c],
            active: Some(a),
            beside: Vec::new(),
            on_chats: false,
        })?;
        let order = ["Tab: Chat 3", "Tab: Chat 1", "Tab: Chat 2"];

        let mut window = Window::launch(index.clone())?;
        // Restored behind the dashboard: in order, with none shown yet.
        assert_eq!(window.tabs(), (order.map(String::from).to_vec(), None));
        window.click("Chats")?;
        assert_eq!(window.tabs().1.as_deref(), Some("Tab: Chat 1"));
        window.press("Next tab", "Ctrl+Tab")?;
        assert_eq!(window.tabs().1.as_deref(), Some("Tab: Chat 2"));
        window.press("Next tab", "Ctrl+Tab")?;
        assert_eq!(window.tabs().1.as_deref(), Some("Tab: Chat 3"));
        window.press("Previous tab", "Ctrl+Shift+Tab")?;
        assert_eq!(window.tabs().1.as_deref(), Some("Tab: Chat 2"));
        drop(window);
        assert_eq!(
            index.load_session()?,
            Some(Session {
                tabs: vec![c, a, b],
                active: Some(b),
                beside: Vec::new(),
                on_chats: true,
            })
        );

        let mut window = Window::launch(index)?;
        window.click("Chats")?;
        assert_eq!(window.tabs().0, order);
        assert_eq!(window.tabs().1.as_deref(), Some("Tab: Chat 2"));
        Ok(())
    }

    #[test]
    fn panes_survive_restarts_without_stale_chats() -> anyhow::Result<()> {
        let [a, b, c, gone] = chats()?;
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        index.save(&[a, b, c])?;
        index.save_session(&Session {
            tabs: vec![a],
            active: Some(a),
            beside: vec![c, gone, a, c, b],
            on_chats: false,
        })?;

        // Launching and closing keeps the panes for the next window.
        drop(Window::launch(index.clone())?);
        let mut window = Window::launch(index.clone())?;
        window.click("Chats")?;
        window.button("Close pane Chat 3")?;
        window.click("Close pane Chat 2")?;
        drop(window);
        let saved = index.load_session()?.context("no session")?;
        assert_eq!((saved.active, saved.beside), (Some(a), vec![c]));
        Ok(())
    }

    #[test]
    fn a_session_saved_without_panes_still_loads() -> anyhow::Result<()> {
        let [a, ..] = chats()?;
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        std::fs::write(
            directory.path().join("list.tabs"),
            format!(r#"{{"tabs":["{a}"],"active":"{a}"}}"#),
        )?;
        assert_eq!(
            index.load_session()?,
            Some(Session {
                tabs: vec![a],
                active: Some(a),
                beside: Vec::new(),
                on_chats: false,
            })
        );
        Ok(())
    }

    #[test]
    fn queued_sessions_coalesce_to_the_latest() -> anyhow::Result<()> {
        let [a, b, ..] = chats()?;
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        assert_eq!(index.load_session()?, None);
        let writer = Writer::start(index.clone())?;
        for i in 0..100 {
            writer.send(Message::Save(Session {
                tabs: vec![a, b],
                active: Some(if i % 2 == 0 { a } else { b }),
                beside: Vec::new(),
                on_chats: false,
            }));
        }
        writer.flush();
        assert_eq!(index.load_session()?.and_then(|s| s.active), Some(b));
        Ok(())
    }

    #[test]
    fn a_removed_chat_leaves_tabs_and_history() -> anyhow::Result<()> {
        let [a, b, ..] = chats()?;
        let mut navigation = opened(&[a, b, a]);
        navigation.sync(&[a, b]);
        navigation.sync(&[a]);
        assert_eq!(navigation.tabs, [a]);
        assert_eq!(navigation.history, [Route::Chat(Some(a))]);
        assert!(!navigation.can_back() && !navigation.can_forward());
        Ok(())
    }
}
