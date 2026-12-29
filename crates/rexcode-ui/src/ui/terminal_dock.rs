//! The terminal docked beside the chats.
//!
//! It shows the same session as the Terminal page. Closing it only unmounts
//! the view: the attachment and its scrollback stay with [`App`], and the
//! program keeps running.

use std::fs;
use std::path::{Path, PathBuf};

use crownui::ext::{Key, Keybind, Modifiers, NamedKey};
use crownui::prelude::*;
use serde::{Deserialize, Serialize};

use super::theme::typography::sized;
use super::theme::{Look, palette, tone};
use super::{App, set, terminal};
use crate::model::Screen;

pub(super) const FILE_NAME: &str = "ui-terminal-panel.json";

const DEFAULT_WIDTH: f32 = 420.0;
const MIN_WIDTH: f32 = 300.0;
/// The width the chats keep while the window has room for both.
const CHATS_WIDTH: f32 = 340.0;
const HANDLE_WIDTH: f32 = 8.0;
const HEADER_BUTTON: f32 = 32.0;
/// How far an arrow key moves the edge, without and with Shift.
const STEP: f32 = 16.0;
const BIG_STEP: f32 = 64.0;

// Zeron's right panel, used by the workspace.
const HEADER_HEIGHT: f32 = 40.0;
const CONTROL: f32 = 28.0;
const CONTROL_RADIUS: f32 = 8.0;
const CARD_RADIUS: f32 = 12.0;
const ICON: f32 = 14.0;
const HOVER_ALPHA: f32 = 0.05;
const PRESSED_ALPHA: f32 = 0.09;
const FOCUS_WIDTH: f32 = 2.0;
const CLOSE_LABEL: &str = "Close terminal panel";

const TERMINAL_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><rect x="1.75" y="2.25" width="12.5" height="11.5" rx="3.25" stroke="#000" stroke-width="1.25"/><path d="M4.75 6.1 6.65 8l-1.9 1.9" stroke="#000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/><path d="M8.4 10.4h2.85" stroke="#000" stroke-width="1.25" stroke-linecap="round"/></svg>"##;
const CLOSE_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><path d="m4.75 4.75 6.5 6.5m0-6.5-6.5 6.5" stroke="#000" stroke-width="1.25" stroke-linecap="round"/></svg>"##;
const EXPAND_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><path d="M9.5 3.25h3.25V6.5M12.5 3.5 9.25 6.75M6.5 12.75H3.25V9.5M3.5 12.5l3.25-3.25" stroke="#000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
const RESTORE_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><path d="M9.25 3.5v3.25h3.25M9.5 6.5l3.25-3.25M6.75 12.5V9.25H3.5M6.5 9.5l-3.25 3.25" stroke="#000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;

/// Shows and hides the panel. It reaches the window even while the terminal
/// has the keyboard, and the terminal gives it no meaning of its own.
const TOGGLE: Keybind = Keybind {
    key: Key::Character('`'),
    modifiers: Modifiers {
        ctrl_key: true,
        ..Modifiers::NONE
    },
};

/// What is kept between launches.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Layout {
    open: bool,
    width: f32,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            open: false,
            width: DEFAULT_WIDTH,
        }
    }
}

impl Layout {
    /// A missing or damaged file means the defaults.
    fn load(path: Option<&Path>) -> Self {
        let mut layout: Self = path
            .and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        if !layout.width.is_finite() || layout.width < MIN_WIDTH {
            layout.width = DEFAULT_WIDTH;
        }
        layout
    }

    /// Replaces the file atomically.
    fn save(self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let parent = path.parent().unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(file.as_file_mut(), &self)?;
        file.persist(path)?;
        Ok(())
    }
}

/// The panel's state, held above the screens.
#[derive(Clone, Copy)]
pub(super) struct Dock {
    open: Signal<bool>,
    /// The chosen width. A narrow window shows less without changing it.
    width: Signal<f32>,
    /// Set when the user opens the panel, so that it takes the keyboard. A
    /// panel that returns with its screen leaves focus alone.
    grab: Signal<bool>,
    /// Whether the panel takes the chats' room too. Not kept between launches,
    /// and `width` stays as it was for Restore.
    pub(super) expanded: Signal<bool>,
    unsaved: Signal<bool>,
    path: Store<Option<PathBuf>>,
}

impl Dock {
    /// The width the chats and the panel ask to keep beside the sidebar.
    pub(super) fn required(self, rt: &mut Runtime, panes: f32) -> f32 {
        if self.open.get(rt) && self.expanded.get(rt) {
            MIN_WIDTH
        } else if self.open.get(rt) {
            panes.max(CHATS_WIDTH) + MIN_WIDTH
        } else {
            panes
        }
    }

    pub(super) fn new(cx: &mut Cx, path: Option<PathBuf>) -> Self {
        let layout = Layout::load(path.as_deref());
        Self {
            open: cx.signal(layout.open),
            width: cx.signal(layout.width),
            grab: cx.signal(false),
            expanded: cx.signal(false),
            unsaved: cx.signal(false),
            path: cx.store(path),
        }
    }

    /// Closing also restores, so that the panel never reopens over the chats.
    fn set_open(self, cx: &mut Cx, open: bool) {
        if !open {
            set(cx, self.expanded, false);
        }
        set(cx, self.open, open);
        self.save(cx);
    }

    fn toggle_expanded(self, cx: &mut Cx) {
        self.expanded.update(cx, |expanded| *expanded = !*expanded);
    }

    fn save(self, cx: &mut Cx) {
        let layout = Layout {
            open: self.open.with_untracked(cx, |open| *open),
            width: self.width.with_untracked(cx, |width| *width),
        };
        let failed = self.path.with(cx, |path| {
            path.as_deref()
                .is_some_and(|path| layout.save(path).is_err())
        });
        set(cx, self.unsaved, failed);
    }
}

/// The width shown for a `chosen` one, in a row `room` wide.
fn fitted(chosen: f32, room: f32) -> f32 {
    // Not laid out yet.
    if room <= 0.0 {
        return chosen;
    }
    chosen
        .clamp(MIN_WIDTH, (room - CHATS_WIDTH).max(MIN_WIDTH))
        .min(room)
}

/// The header button, which also carries the keyboard shortcut. From another
/// screen it goes to the chats and opens the panel there.
pub(super) fn toggle(app: App) -> impl View {
    let ui = app.ui;
    let dock = ui.dock;
    super::workspace::panel_button(ui.workspace, false)
        .p(5.0)
        .label(bind(move |rt| {
            let beside_chats = ui.chrome.with(rt, |c| c.screen) == Screen::Chats;
            if beside_chats && dock.open.get(rt) {
                "Hide terminal panel".to_owned()
            } else {
                "Show terminal panel".to_owned()
            }
        }))
        .shrink(0.0)
        .bg(tone(
            ui.scheme,
            if ui.workspace {
                |p| p.window
            } else {
                |p| p.raised
            },
        ))
        .shortcut(TOGGLE)
        .focus_visible(move |style| {
            if ui.workspace {
                style.ring(FOCUS_WIDTH, focus_color(ui.scheme))
            } else {
                style
            }
        })
        .on_click(move |cx, _| {
            let beside_chats = ui.chrome.with_untracked(cx, |c| c.screen == Screen::Chats);
            let open = !(beside_chats && dock.open.with_untracked(cx, |open| *open));
            set(cx, dock.grab, open);
            dock.set_open(cx, open);
            if !beside_chats {
                app.act(cx, |controller| controller.show(Screen::Chats));
            }
        })
}

/// `screens`, with the panel to their right while the chats show. An expanded
/// panel takes the entire row. The shell detaches the chat controls until Restore.
pub(super) fn beside(app: App, screens: impl View + 'static) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let panes = ui.panes;
        let room = cx.signal(0.0);
        // The whole row, which an expanded panel takes.
        let full = cx.signal(0.0);
        let row = cx.build(
            hstack((
                vstack(screens)
                    .items_stretch()
                    .flex_1()
                    .min_w(0.0)
                    .min_h(0.0)
                    .hidden(bind(move |rt| {
                        ui.dock.expanded.get(rt)
                            && ui.chrome.with(rt, |c| c.screen) == Screen::Chats
                    })),
                panel(app, room, full),
            ))
            .items_stretch()
            .flex_1()
            .min_w(0.0)
            .min_h(0.0),
        );
        let size = cx.observe_size(row);
        cx.effect(move |runtime| {
            let width = size.get(runtime).width;
            // Discount the additional space needed by split chats before
            // fitting the panel. Keep its saved width for when space returns.
            let extra = (panes.least_width(runtime) - CHATS_WIDTH).max(0.0);
            set(runtime, room, (width - extra).max(MIN_WIDTH).min(width));
            set(runtime, full, width);
        });
        Built(row)
    })
}

fn panel(app: App, room: Signal<f32>, full: Signal<f32>) -> impl View {
    let ui = app.ui;
    let dock = ui.dock;
    keyed(
        move |rt| dock.open.get(rt) && ui.chrome.with(rt, |c| c.screen) == Screen::Chats,
        move |cx, shown| {
            if !shown {
                return vstack(()).display_none().boxed();
            }
            let grab = dock.grab.with_untracked(cx, |grab| *grab);
            set(cx, dock.grab, false);
            let header = if ui.workspace {
                workspace_header(ui.scheme, dock).boxed()
            } else {
                classic_header(ui.scheme, dock).boxed()
            };
            let unsaved = show(
                dock.unsaved,
                || {
                    text("The panel layout could not be saved.")
                        .text_size(12.0)
                        .px(12.0)
                },
                || vstack(()).display_none(),
            )
            .shrink(0.0);
            let mut content = vstack((header, unsaved, terminal::view(app.clone(), grab)))
                .items_stretch()
                .flex_1()
                .min_w(0.0)
                .min_h(0.0);
            if ui.workspace {
                content = card(content, ui.scheme);
            }
            hstack((handle(cx, ui.scheme, dock, room), content))
                .items_stretch()
                .w(bind(move |rt| {
                    let full = full.get(rt);
                    if dock.expanded.get(rt) && full > 0.0 {
                        full
                    } else {
                        fitted(dock.width.get(rt), room.get(rt))
                    }
                }))
                .shrink(0.0)
                .overflow_hidden()
                .boxed()
        },
    )
    .flex_row()
    .items_stretch()
    .shrink(0.0)
}

/// Zeron's inset card: a rounded surface with a hairline edge.
fn card<S: Styled>(content: S, scheme: Signal<Look>) -> S {
    content
        .bg(tone(scheme, |p| p.surface))
        .border(1.0)
        .border_color(tone(scheme, |p| p.border))
        .rounded(CARD_RADIUS)
        .overflow_hidden()
}

fn classic_header(scheme: Signal<Look>, dock: Dock) -> impl View {
    hstack((
        text("Docked terminal").font_semibold().flex_1().min_w(0.0),
        button(bind(move |rt| {
            if dock.expanded.get(rt) { "⤡" } else { "⤢" }.to_owned()
        }))
        .label(expand_label(dock))
        .w(HEADER_BUTTON)
        .shrink(0.0)
        .bg(tone(scheme, |p| p.raised))
        .on_click(move |cx, _| dock.toggle_expanded(cx)),
        button("×")
            .label(CLOSE_LABEL)
            .w(HEADER_BUTTON)
            .shrink(0.0)
            .bg(tone(scheme, |p| p.raised))
            .on_click(move |cx, _| dock.set_open(cx, false)),
    ))
    .items_center()
    .gap(8.0)
    .px(12.0)
    .shrink(0.0)
}

/// Zeron's tab strip: the panel's tab on the left, quiet icon buttons on the right.
fn workspace_header(scheme: Signal<Look>, dock: Dock) -> impl View {
    let expand = header_button(
        scheme,
        (
            header_icon(scheme, EXPAND_ICON).hidden(bind(move |rt| dock.expanded.get(rt))),
            header_icon(scheme, RESTORE_ICON).hidden(bind(move |rt| !dock.expanded.get(rt))),
        ),
    )
    .label(expand_label(dock))
    .on_click(move |cx, _| dock.toggle_expanded(cx));
    let close = header_button(scheme, header_icon(scheme, CLOSE_ICON))
        .label(CLOSE_LABEL)
        .on_click(move |cx, _| dock.set_open(cx, false));
    hstack((tab(scheme), spacer(), expand, close))
        .items_center()
        .gap(2.0)
        .h(HEADER_HEIGHT)
        .px((HEADER_HEIGHT - CONTROL) / 2.0)
        .shrink(0.0)
}

/// The selected tab. There is only one, so it does nothing when pressed.
fn tab(scheme: Signal<Look>) -> impl View {
    hstack((
        header_icon(scheme, TERMINAL_ICON),
        text("Docked terminal")
            .text_size(sized(12.0))
            .font_medium()
            .line_clamp(1),
    ))
    .items_center()
    .gap(6.0)
    .h(CONTROL)
    .min_w(0.0)
    .pl(7.0)
    .pr(10.0)
    .rounded(CONTROL_RADIUS)
    .bg(ink(scheme, PRESSED_ALPHA))
}

fn header_icon(scheme: Signal<Look>, source: &'static str) -> Element<impl crownui::ext::Kind> {
    icon(source, tone(scheme, |p| p.muted))
        .size(ICON)
        .shrink(0.0)
}

/// A transparent square that fills on hover and press. Enter and Space click it.
fn header_button(scheme: Signal<Look>, content: impl ViewSeq) -> Element<impl crownui::ext::Kind> {
    hstack(content)
        .role(Role::Button)
        .focusable(true)
        .cursor(CursorIcon::Pointer)
        .size(CONTROL)
        .shrink(0.0)
        .items_center()
        .justify_center()
        .rounded(CONTROL_RADIUS)
        .hover(move |style| style.bg(ink(scheme, HOVER_ALPHA)))
        .active(move |style| style.bg(ink(scheme, PRESSED_ALPHA)))
        .focus_visible(move |style| style.ring(FOCUS_WIDTH, focus_color(scheme)))
}

/// A translucent wash of the text color.
fn ink(scheme: Signal<Look>, alpha: f32) -> impl IntoProp<Color> {
    bind(move |rt| Color {
        a: alpha,
        ..palette(scheme.get(rt)).text
    })
}

fn focus_color(scheme: Signal<Look>) -> impl IntoProp<Color> {
    bind(move |rt| Color {
        a: 0.6,
        ..palette(scheme.get(rt)).accent
    })
}

fn expand_label(dock: Dock) -> impl IntoProp<String> {
    bind(move |rt| {
        if dock.expanded.get(rt) {
            "Restore terminal panel".to_owned()
        } else {
            "Expand terminal panel".to_owned()
        }
    })
}

/// The panel's left edge. Drag it, or use the arrow keys (further with Shift);
/// Home, Enter or a double click restores the default width.
fn handle(cx: &mut Cx, scheme: Signal<Look>, dock: Dock, room: Signal<f32>) -> impl View + use<> {
    // The shown width when the drag began.
    let grabbed = cx.store(0.0_f32);
    let shown = move |cx: &mut Cx| {
        let room = room.with_untracked(cx, |room| *room);
        dock.width.with_untracked(cx, |width| fitted(*width, room))
    };
    let resize = move |cx: &mut Cx, chosen: f32| {
        let room = room.with_untracked(cx, |room| *room);
        set(cx, dock.width, fitted(chosen.max(MIN_WIDTH), room));
    };
    // The edge is on the left, so moving left widens the panel.
    let dragged = move |cx: &mut Cx, total: Vector| {
        let from = grabbed.with(cx, |width| *width);
        resize(cx, from - total.x);
    };
    hstack(vstack(()).w(2.0).rounded(1.0).bg(tone(scheme, |p| p.muted)))
        .items_stretch()
        .justify_center()
        // An expanded panel has no edge to move.
        .w(bind(move |rt| {
            if dock.expanded.get(rt) {
                0.0
            } else {
                HANDLE_WIDTH
            }
        }))
        .hidden(bind(move |rt| dock.expanded.get(rt)))
        .shrink(0.0)
        .cursor(CursorIcon::ColResize)
        .opacity(0.25)
        .hover(|style| style.opacity(1.0))
        .focus_visible(|style| style.opacity(1.0))
        .role(Role::Separator)
        .focusable(true)
        .label("Resize terminal panel")
        .value(bind(move |rt| {
            format!("{:.0}", fitted(dock.width.get(rt), room.get(rt)))
        }))
        .on_drag_start(move |cx, event| {
            event.stop_propagation();
            let width = shown(cx);
            grabbed.update(cx, |grabbed| *grabbed = width);
            dragged(cx, event.total);
        })
        .on_drag(move |cx, event| {
            event.stop_propagation();
            dragged(cx, event.total);
        })
        // Written once per drag, not for every movement.
        .on_drag_end(move |cx, event| {
            event.stop_propagation();
            dock.save(cx);
        })
        .on_double_click(move |cx, _| {
            set(cx, dock.width, DEFAULT_WIDTH);
            dock.save(cx);
        })
        .on_key_down(move |cx, event| {
            let step = if event.modifiers.shift_key {
                BIG_STEP
            } else {
                STEP
            };
            match event.key {
                Key::Named(NamedKey::ArrowLeft) => {
                    let width = shown(cx);
                    resize(cx, width + step);
                }
                Key::Named(NamedKey::ArrowRight) => {
                    let width = shown(cx);
                    resize(cx, width - step);
                }
                Key::Named(NamedKey::Home | NamedKey::Enter) => set(cx, dock.width, DEFAULT_WIDTH),
                _ => return,
            }
            event.prevent_default();
            event.stop_propagation();
            dock.save(cx);
        })
}

/// A view that is already mounted.
struct Built(crownui::ext::NodeId);

impl View for Built {
    fn build(self, _cx: &mut Cx) -> crownui::ext::NodeId {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_width_leaves_room_for_the_chats() {
        assert_eq!(fitted(500.0, 0.0), 500.0);
        assert_eq!(fitted(500.0, 1200.0), 500.0);
        assert_eq!(fitted(2000.0, 1200.0), 860.0);
        assert_eq!(fitted(100.0, 1200.0), MIN_WIDTH);
        // Too narrow for both: the least width, and never wider than the row.
        assert_eq!(fitted(500.0, 550.0), MIN_WIDTH);
        assert_eq!(fitted(500.0, 250.0), 250.0);
    }

    #[test]
    fn the_layout_is_kept_and_damage_means_defaults() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("state").join(FILE_NAME);
        assert_eq!(Layout::load(Some(&path)), Layout::default());
        let layout = Layout {
            open: true,
            width: 512.0,
        };
        layout.save(&path)?;
        assert_eq!(Layout::load(Some(&path)), layout);
        fs::write(&path, r#"{"open":true,"width":-4}"#)?;
        assert_eq!(Layout::load(Some(&path)).width, DEFAULT_WIDTH);
        fs::write(&path, "not json")?;
        assert_eq!(Layout::load(Some(&path)), Layout::default());
        Ok(())
    }
}
