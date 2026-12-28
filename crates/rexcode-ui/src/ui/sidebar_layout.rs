//! Collapsing the sidebar, and fitting the shell into a narrow window.
//!
//! A collapsed sidebar stays mounted, so its filter and open panels survive. It
//! is hidden from pointers, the Tab order and assistive technology, and the
//! screens it offered move under the header.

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
    collapsed: Signal<bool>,
    compact: Signal<bool>,
}

impl SidebarLayout {
    pub(super) fn new(cx: &mut Cx) -> Self {
        Self {
            collapsed: cx.signal(false),
            compact: cx.signal(false),
        }
    }

    /// Builds `shell`, which fills the window, and follows its width.
    pub(super) fn measure(self, shell: impl View) -> impl View {
        component(move |cx| {
            let node = cx.build(shell);
            let size = cx.observe_size(node);
            cx.effect(move |runtime| {
                let width = size.get(runtime).width;
                // Zero until the first layout.
                if width > 0.0 {
                    set(runtime, self.compact, is_compact(width));
                }
            });
            Built(node)
        })
    }

    /// Gives `sidebar` its width, or none while collapsed.
    pub(super) fn column(self, sidebar: impl View) -> impl View {
        vstack(sidebar)
            .items_stretch()
            .shrink(0.0)
            .min_w(0.0)
            .w(bind(move |rt| {
                if self.collapsed.get(rt) {
                    0.0
                } else {
                    self.width(rt)
                }
            }))
            .hidden(bind(move |rt| self.collapsed.get(rt)))
    }

    /// The width of the sidebar while it shows.
    pub(super) fn width(self, runtime: &mut Runtime) -> f32 {
        if self.compact.get(runtime) {
            COMPACT_WIDTH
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
    pub(super) fn toggle(self, app: &App) -> impl View + use<> {
        let collapsed = self.collapsed;
        button("☰")
            .label(bind(move |rt| {
                if collapsed.get(rt) {
                    "Show sidebar".to_owned()
                } else {
                    "Hide sidebar".to_owned()
                }
            }))
            .shrink(0.0)
            .bg(tone(app.ui.scheme, |p| p.raised))
            .shortcut(TOGGLE)
            .on_click(move |cx, _| collapsed.update(cx, |collapsed| *collapsed = !*collapsed))
    }

    /// The screens, under the header while the sidebar is collapsed.
    pub(super) fn screens(self, app: App) -> impl View {
        show(
            self.collapsed,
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

#[test]
fn the_compact_layout_starts_under_850() {
    assert!(is_compact(760.0));
    assert!(is_compact(849.5));
    assert!(!is_compact(850.0));
}
