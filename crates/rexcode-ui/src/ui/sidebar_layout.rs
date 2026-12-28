//! Collapsing the sidebar, and fitting the shell into a narrow window.
//!
//! A collapsed sidebar stays mounted, so its filter and open panels survive. It
//! is hidden from pointers, the Tab order and assistive technology, and the
//! screens it offered move under the header.
//!
//! The sidebar also steps aside while the window has no room for it beside the
//! chat panes, and returns when there is. That never changes what the user
//! chose. Showing it anyway lasts until the window or the panes need more room.

use crownui::ext::{Key, Keybind, Modifier, Modifiers, NodeId, StyleProp};
use crownui::prelude::*;

use super::theme::tone;
use super::{App, nav, set};
use crate::model::Screen;

/// Windows narrower than this, in logical pixels, use the compact layout.
const COMPACT_BELOW: f32 = 850.0;
const WIDTH: f32 = 256.0;
const COMPACT_WIDTH: f32 = 208.0;

/// Hides the sidebar, and shows it again.
const TOGGLE: Keybind = Keybind {
    key: Key::Character('b'),
    modifiers: Modifiers {
        ctrl_key: true,
        ..Modifiers::NONE
    },
};

/// The layout choices shared by every screen.
#[derive(Clone, Copy)]
pub(super) struct SidebarLayout {
    /// Chosen by the user. Resizing the window never changes it.
    pub(super) workspace: bool,
    collapsed: Signal<bool>,
    compact: Signal<bool>,
    /// The window's width, zero until the first layout.
    pub(super) window: Signal<f32>,
    /// The width the screen asks to keep beside the sidebar.
    need: Signal<f32>,
    /// The window width and need at which the user showed the sidebar despite
    /// there being no room for it.
    forced: Signal<Option<(f32, f32)>>,
    /// Whether the sidebar is out of view, by choice or for room.
    hidden: Signal<bool>,
}

impl SidebarLayout {
    pub(super) fn new(cx: &mut Cx) -> Self {
        let layout = Self {
            workspace: false,
            collapsed: cx.signal(false),
            compact: cx.signal(false),
            window: cx.signal(0.0),
            need: cx.signal(0.0),
            forced: cx.signal(None),
            hidden: cx.signal(false),
        };
        cx.effect(move |runtime| {
            let window = layout.window.get(runtime);
            let need = layout.need.get(runtime);
            let crowded = is_crowded(window, need);
            let forced = layout
                .forced
                .get(runtime)
                .filter(|&at| still_forced(at, window, need));
            set(runtime, layout.forced, forced);
            let collapsed = layout.collapsed.get(runtime);
            set(
                runtime,
                layout.hidden,
                collapsed || (crowded && forced.is_none()),
            );
        });
        layout
    }

    /// Keeps `need` pixels free beside the sidebar, hiding it if necessary.
    pub(super) fn follow(self, cx: &mut Cx, need: impl Fn(&mut Runtime) -> f32 + 'static) {
        cx.effect(move |runtime| {
            let need = need(runtime);
            set(runtime, self.need, need);
        });
    }

    /// Builds `shell`, which fills the window, and follows its width.
    pub(super) fn measure(self, shell: impl View, composer_limit: Signal<f32>) -> impl View {
        component(move |cx| {
            let node = cx.build(shell);
            let size = cx.observe_size(node);
            cx.effect(move |runtime| {
                let measured = size.get(runtime);
                // A multiline draft needs additional room for attachments and
                // actions. Keep at least half of a tall window for the chat.
                set(
                    runtime,
                    composer_limit,
                    (measured.height * 0.46).clamp(240.0, 420.0),
                );
                let width = measured.width;
                // Zero until the first layout.
                if width > 0.0 {
                    set(runtime, self.compact, is_compact(width));
                    set(runtime, self.window, width);
                }
            });
            Built(node)
        })
    }

    /// Gives `sidebar` its width, or none while hidden.
    pub(super) fn column(self, sidebar: impl View) -> impl View {
        vstack(sidebar)
            .items_stretch()
            .shrink(0.0)
            .min_w(0.0)
            .w(bind(move |rt| {
                if self.hidden.get(rt) {
                    0.0
                } else {
                    self.width(rt)
                }
            }))
            .hidden(bind(move |rt| self.hidden.get(rt)))
    }

    /// The width of the sidebar while it shows.
    pub(super) fn width(self, runtime: &mut Runtime) -> f32 {
        if self.compact.get(runtime) {
            COMPACT_WIDTH
        } else if self.workspace {
            272.0
        } else {
            WIDTH
        }
    }

    /// Lets the header take more lines in a narrow window instead of clipping.
    pub(super) fn wrapping(self) -> Modifier {
        Modifier::Bound(Box::new(move |runtime| {
            StyleProp::FlexWrap(self.compact.get(runtime))
        }))
    }

    /// The header button, which also carries the keyboard shortcut.
    pub(super) fn reveal(self, cx: &mut Cx) {
        let w = self.window.get(cx);
        let n = self.need.get(cx);
        set(cx, self.forced, is_crowded(w, n).then_some((w, n)));
        set(cx, self.collapsed, false);
    }

    pub(super) fn toggle(self, app: &App) -> impl View + use<> {
        super::workspace::panel_button(self.workspace, true)
            .label(bind(move |rt| {
                if self.hidden.get(rt) {
                    "Show sidebar".to_owned()
                } else {
                    "Hide sidebar".to_owned()
                }
            }))
            .shrink(0.0)
            .bg(tone(
                app.ui.scheme,
                if self.workspace {
                    |p| p.window
                } else {
                    |p| p.raised
                },
            ))
            .p(5.0)
            .shortcut(TOGGLE)
            .on_click(move |cx, _| {
                // Toggle what is seen, which room may have decided.
                if self.hidden.get(cx) {
                    let (window, need) = (self.window.get(cx), self.need.get(cx));
                    let forced = is_crowded(window, need).then_some((window, need));
                    set(cx, self.forced, forced);
                    set(cx, self.collapsed, false);
                } else {
                    set(cx, self.forced, None);
                    set(cx, self.collapsed, true);
                }
            })
    }

    /// The screens, under the header while the sidebar is hidden.
    pub(super) fn screens(self, app: App) -> impl View {
        show(
            self.hidden,
            move || {
                hstack((
                    nav(app.clone(), "Dashboard", Screen::Dashboard),
                    nav(app.clone(), "Chats", Screen::Chats),
                    nav(app.clone(), "Files", Screen::Files),
                    nav(app.clone(), "Terminal", Screen::Terminal),
                    nav(app.clone(), "MCP", Screen::Mcp),
                ))
                .flex_wrap()
                .gap(4.0)
                .px(12.0)
                .pb(8.0)
            },
            || vstack(()).display_none(),
        )
        .shrink(0.0)
    }
}

/// A view that is already mounted.
struct Built(NodeId);

impl View for Built {
    fn build(self, _cx: &mut Cx) -> NodeId {
        self.0
    }
}

fn is_compact(width: f32) -> bool {
    width < COMPACT_BELOW
}

/// Whether the sidebar would leave less than `need` of a `window` this wide.
fn is_crowded(window: f32, need: f32) -> bool {
    let sidebar = if is_compact(window) {
        COMPACT_WIDTH
    } else {
        WIDTH
    };
    window > 0.0 && need > 0.0 && window - sidebar < need
}

/// Whether a sidebar shown `at` a window width and need stays shown. Narrowing,
/// needing more, or finding room again ends it. A screen that needs nothing
/// leaves it for the return to the chats.
fn still_forced(at: (f32, f32), window: f32, need: f32) -> bool {
    window >= at.0 && need <= at.1 && (need <= 0.0 || is_crowded(window, need))
}

#[test]
fn the_sidebar_is_crowded_out_only_by_a_need_it_leaves_unmet() {
    assert!(!is_crowded(0.0, 688.0));
    assert!(!is_crowded(500.0, 0.0));
    assert!(is_crowded(943.0, 688.0));
    assert!(!is_crowded(944.0, 688.0));
    // The compact sidebar leaves more, but still not enough here.
    assert!(is_crowded(849.0, 688.0));
}

#[test]
fn showing_it_anyway_ends_when_room_shrinks_or_returns() {
    let at = (900.0, 688.0);
    assert!(still_forced(at, 900.0, 688.0));
    assert!(still_forced(at, 920.0, 688.0));
    assert!(still_forced(at, 900.0, 0.0));
    assert!(!still_forced(at, 899.0, 688.0));
    assert!(!still_forced(at, 900.0, 1036.0));
    assert!(!still_forced(at, 1000.0, 688.0));
}

#[test]
fn the_compact_layout_starts_under_850() {
    assert!(is_compact(760.0));
    assert!(is_compact(849.5));
    assert!(!is_compact(850.0));
}
