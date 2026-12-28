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

use super::theme::tone;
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
            let header = hstack((
                text("Docked terminal").font_semibold().flex_1().min_w(0.0),
                button(bind(move |rt| {
                    if dock.expanded.get(rt) { "⤡" } else { "⤢" }.to_owned()
                }))
                .label(bind(move |rt| {
                    if dock.expanded.get(rt) {
                        "Restore terminal panel".to_owned()
                    } else {
                        "Expand terminal panel".to_owned()
                    }
                }))
                .w(HEADER_BUTTON)
                .shrink(0.0)
                .bg(tone(ui.scheme, |p| p.raised))
                .on_click(move |cx, _| {
                    dock.expanded.update(cx, |expanded| *expanded = !*expanded);
                }),
                button("×")
                    .label("Close terminal panel")
                    .w(HEADER_BUTTON)
                    .shrink(0.0)
                    .bg(tone(ui.scheme, |p| p.raised))
                    .on_click(move |cx, _| dock.set_open(cx, false)),
            ))
            .items_center()
            .gap(8.0)
            .px(12.0)
            .shrink(0.0);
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
            hstack((
                handle(cx, ui.scheme, dock, room),
                vstack((header, unsaved, terminal::view(app.clone(), grab)))
                    .items_stretch()
                    .flex_1()
                    .min_w(0.0)
                    .min_h(0.0),
            ))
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

/// The panel's left edge. Drag it, or use the arrow keys (further with Shift);
/// Home, Enter or a double click restores the default width.
fn handle(
    cx: &mut Cx,
    scheme: Signal<super::Look>,
    dock: Dock,
    room: Signal<f32>,
) -> impl View + use<> {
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
