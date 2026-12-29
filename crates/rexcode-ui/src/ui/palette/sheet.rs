//! Workspace search is anchored to the window, independently of the rail.
//! The classic dashboard keeps CrownUI's centered dialog.

use super::super::App;
use super::{SidebarLayout, body};
use crownui::ext::{Key, Kind, NamedKey, NodeId};
use crownui::prelude::*;

const WIDTH: f32 = 640.0;
const TOP: f32 = 88.0;
const CHROME: f32 = 52.0 + 38.0 + 40.0 + 3.0 + 2.0; // bars, rules and border
const MAX_LIST: f32 = 400.0;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Room {
    pub width: f32,
    pub top: f32,
    pub list: f32,
    pub footer: f32,
    pub scopes: f32,
}

impl Room {
    pub(super) fn for_window(size: Size) -> Self {
        let width = (size.width - 24.0).clamp(0.0, WIDTH);
        let height = size.height;
        // Yield the top margin first, then the footer and scope bar. Tab
        // changes scope and Escape closes even in a very short window.
        let footer = if height < 206.0 { 0.0 } else { 40.0 };
        let scopes = if height < 150.0 { 0.0 } else { 38.0 };
        let chrome = CHROME - 40.0 - 38.0 + footer + scopes;
        let bottom = (height - chrome - 80.0).clamp(0.0, 19.0);
        let top = (height - chrome - bottom - 160.0).clamp(0.0, TOP);
        let list = (height - top - chrome - bottom).clamp(0.0, MAX_LIST);
        Self {
            width,
            top,
            list,
            footer,
            scopes,
        }
    }
}

struct Overlay {
    app: App,
    open: Signal<bool>,
    layout: SidebarLayout,
}

impl Kind for Overlay {
    const NAME: &'static str = "workspace_search";
    fn mount(self, cx: &mut Cx, node: NodeId) {
        cx.set_modal(node);
        let size = cx.observe_size(node);
        cx.set_children(node, body(self.app, self.open, Some((size, self.layout))));
    }
}

pub(in crate::ui) fn view(app: App, open: Signal<bool>, layout: SidebarLayout) -> impl View {
    show(
        open,
        move || {
            Element::new(Overlay {
                app: app.clone(),
                open,
                layout,
            })
            .absolute()
            .inset(0.0)
            .flex_col()
            .items_center()
            .overflow_hidden()
            .bg(Color::new(0.0, 0.0, 0.0, 0.38))
            .on_key_down(move |cx, event| {
                if event.key == Key::Named(NamedKey::Escape) {
                    event.prevent_default();
                    open.set(cx, false);
                }
            })
            .on_pointer_down(move |cx, event| {
                event.prevent_default();
                open.set(cx, false);
            })
        },
        || vstack(()).display_none(),
    )
    .absolute()
    .inset(0.0)
    .hidden(bind(move |rt| !open.get(rt)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_palette_fits_short_and_narrow_windows() {
        let regular = Room::for_window(Size::new(960.0, 640.0));
        assert_eq!(
            (regular.width, regular.top, regular.list),
            (640., 88., 398.)
        );
        for height in [
            80., 110., 149., 150., 205., 206., 240., 300., 500., 640., 1000.,
        ] {
            let room = Room::for_window(Size::new(320., height));
            assert_eq!(room.width, 296.);
            assert!(room.list <= MAX_LIST);
            assert!(room.top + 57. + room.scopes + room.list + room.footer <= height);
        }
    }
}
