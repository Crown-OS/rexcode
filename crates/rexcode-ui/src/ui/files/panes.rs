//! Which of the tree and the editor are shown, depending on the room.

use crownui::ext::NodeId;
use crownui::prelude::*;

pub(super) const TREE_WIDTH: f32 = 240.0;
pub(super) const GAP: f32 = 12.0;
/// Keep at least 276 logical pixels for the editor beside the tree.
const NARROW: f32 = TREE_WIDTH + GAP + 276.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Panes {
    /// Zero until the first layout, which counts as wide.
    pub width: f32,
    /// The user's choice while wide. It survives a spell of being narrow.
    wide_hidden: bool,
    /// The tree was asked to cover the editor. Forgotten on leaving a width.
    narrow_open: bool,
}

impl Panes {
    pub fn narrow(self) -> bool {
        self.width > 0.0 && self.width < NARROW
    }

    pub fn resize(&mut self, width: f32) {
        let was_narrow = self.narrow();
        self.width = width;
        if self.narrow() != was_narrow {
            self.narrow_open = false;
        }
    }

    /// `blank`: the editor has nothing to show. `urgent`: it must be seen.
    pub fn tree_shown(self, blank: bool, urgent: bool) -> bool {
        if self.narrow() {
            !urgent && (self.narrow_open || blank)
        } else {
            !self.wide_hidden
        }
    }

    pub fn toggle(&mut self, shown: bool) {
        if self.narrow() {
            self.narrow_open = !shown;
        } else {
            self.wide_hidden = shown;
        }
    }

    /// A file was chosen, so a narrow view goes to it.
    pub fn picked(&mut self) {
        self.narrow_open = false;
    }
}

/// Keeps `panes` informed of the laid out width of `view`.
pub(super) struct Measured<V> {
    pub view: V,
    pub panes: Signal<Panes>,
}

impl<V: View> View for Measured<V> {
    fn build(self, cx: &mut Cx) -> NodeId {
        let node = self.view.build(cx);
        let size = cx.observe_size(node);
        let panes = self.panes;
        cx.effect(move |rt| {
            let width = size.get(rt).width;
            // Zero is a hidden view, which says nothing about the room.
            if width > 0.0 && panes.with_untracked(rt, |p| p.width != width) {
                panes.update(rt, |p| p.resize(width));
            }
        });
        node
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(width: f32) -> Panes {
        let mut panes = Panes::default();
        panes.resize(width);
        panes
    }

    #[test]
    fn unmeasured_and_wide_keep_the_tree_beside() {
        for panes in [Panes::default(), at(1000.0)] {
            assert!(!panes.narrow());
            assert!(panes.tree_shown(false, false));
        }
    }

    #[test]
    fn narrow_shows_one_pane_at_a_time() {
        assert!(at(510.0).narrow());
        assert!(!at(528.0).narrow());
        let mut panes = at(400.0);
        assert!(panes.tree_shown(true, false), "nothing else to show");
        assert!(!panes.tree_shown(false, false));
        panes.toggle(false);
        assert!(panes.tree_shown(false, false));
        assert!(
            !panes.tree_shown(false, true),
            "a question needs the editor"
        );
        panes.picked();
        assert!(!panes.tree_shown(false, false));
        panes.toggle(false);
        panes.toggle(true);
        assert!(!panes.tree_shown(false, false));
    }

    #[test]
    fn resizing_restores_the_wide_choice_and_closes_the_narrow_tree() {
        let mut panes = at(400.0);
        panes.toggle(false);
        panes.resize(1000.0);
        assert!(panes.tree_shown(false, false));
        panes.resize(400.0);
        assert!(!panes.tree_shown(false, false));
        panes.resize(1000.0);
        panes.toggle(true);
        panes.resize(400.0);
        panes.resize(1000.0);
        assert!(!panes.tree_shown(false, false));
    }
}
