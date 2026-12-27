//! Back and Forward through the places the window has shown, and a tab for each
//! chat opened. [`Navigation`] is plain state; [`bar`] draws it.
//!
//! Places are recorded from what is published, so every way of getting
//! somewhere counts, whether it starts here, in the sidebar or elsewhere.

use std::collections::{HashMap, HashSet};

use crownui::ext::{Key, Keybind, Modifiers, NamedKey};
use crownui::kit::{context_menu_at, menu_item};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::theme::{self, tone};
use super::{App, set};
use crate::Controller;
use crate::model::Screen;

/// A place Back and Forward can return to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Dashboard,
    Files,
    Chat(Option<ConversationId>),
}

impl Route {
    fn of(screen: Screen, selected: Option<ConversationId>) -> Self {
        match screen {
            Screen::Dashboard => Self::Dashboard,
            Screen::Files => Self::Files,
            Screen::Chats => Self::Chat(selected),
        }
    }

    fn chat(self) -> Option<ConversationId> {
        match self {
            Self::Chat(id) => id,
            Self::Dashboard | Self::Files => None,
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
    /// Copies the navigation state to what is drawn.
    fn refresh(&self, runtime: &mut Runtime) {
        let ui = self.app.ui;
        let shown = ui
            .chrome
            .with_untracked(runtime, |c| Route::of(c.screen, c.selected).chat());
        let (back, forward, ids) = self
            .state
            .with(runtime, |n| (n.can_back(), n.can_forward(), n.tabs.clone()));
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
        // Titles, statuses and removals. The chats are published before the
        // chrome, so this must not record a route.
        let listed = bar.clone();
        cx.effect(move |runtime| {
            let ids: Vec<_> = ui
                .chats
                .with(runtime, |chats| chats.iter().map(|chat| chat.id).collect());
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
                routed.state.update(runtime, |n| n.visit(route));
                routed.refresh(runtime);
            }
        });
        view(cx, bar)
    })
}

fn view(cx: &mut Cx, bar: Bar) -> impl View + use<> {
    let scheme = bar.app.ui.scheme;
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
    .label("Open chats");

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
        control_button("←", "Back", scheme)
            .shortcut(keybind(NamedKey::ArrowLeft, alt))
            .disabled(bind(move |rt| !back.get(rt)))
            .on_click({
                let bar = bar.clone();
                move |cx, _| bar.travel(cx, Navigation::back)
            }),
        control_button("→", "Forward", scheme)
            .shortcut(keybind(NamedKey::ArrowRight, alt))
            .disabled(bind(move |rt| !forward.get(rt)))
            .on_click({
                let bar = bar.clone();
                move |cx, _| bar.travel(cx, Navigation::forward)
            }),
        control_button("‹", "Previous tab", scheme)
            .shortcut(keybind(NamedKey::Tab, control_shift))
            .disabled(bind(move |rt| tabs.with(rt, Vec::is_empty)))
            .on_click(move |cx, _| previous.step(cx, Step::Previous)),
        control_button("›", "Next tab", scheme)
            .shortcut(keybind(NamedKey::Tab, control))
            .disabled(bind(move |rt| tabs.with(rt, Vec::is_empty)))
            .on_click(move |cx, _| next.step(cx, Step::Next)),
        strip,
        context_menu_at(menu, choices),
    ))
    .items_center()
    .gap(4.0)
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
) -> Element<impl crownui::ext::Kind> {
    button(symbol)
        .label(name)
        .shrink(0.0)
        .bg(tone(scheme, |p| p.raised))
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
    use super::*;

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
