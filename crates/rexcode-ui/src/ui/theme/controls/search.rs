//! Find and focus a control in the appearance panel without rebuilding it.
//! A font query or a theme import in progress survives moving between sections.

use super::super::{Look, tone};
use crate::ui::markdown::mounted;
use crownui::ext::NodeId;
use crownui::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

struct Target {
    name: &'static str,
    words: String,
    node: NodeId,
}

#[derive(Clone, Default)]
pub(in crate::ui) struct Search(Rc<RefCell<Vec<Target>>>);

fn first_control(cx: &Cx, node: NodeId) -> Option<NodeId> {
    let element = cx.tree().get(node)?;
    if element.is_focusable() {
        return Some(node);
    }
    element
        .children()
        .iter()
        .find_map(|child| first_control(cx, *child))
}

impl Search {
    pub(in crate::ui) fn target<V: View>(
        &self,
        name: &'static str,
        aliases: &'static str,
        content: V,
    ) -> impl View + use<V> {
        let targets = self.0.clone();
        mounted(content, move |cx, node| {
            let cleanup = targets.clone();
            cx.on_cleanup(move |_| cleanup.borrow_mut().retain(|t| t.node != node));
            targets.borrow_mut().push(Target {
                name,
                words: format!("appearance {name} {aliases}").to_lowercase(),
                node,
            });
        })
    }

    fn matches(&self, query: &str) -> Vec<(&'static str, NodeId)> {
        let words = query.to_lowercase();
        let terms: Vec<_> = words.split_whitespace().collect();
        if terms.is_empty() {
            return Vec::new();
        }
        self.0
            .borrow()
            .iter()
            .filter(|entry| terms.iter().all(|part| entry.words.contains(part)))
            .map(|entry| (entry.name, entry.node))
            .collect()
    }
}

fn jump(cx: &mut Cx, query: Signal<String>, node: NodeId) {
    if let Some(target) = first_control(cx, node) {
        query.set(cx, String::new());
        cx.request_focus(target);
    }
}

pub(super) fn field(search: Search, look: Signal<Look>) -> impl View {
    component(move |cx| {
        let query = cx.signal(String::new());
        let submit = search.clone();
        let matches = keyed(
            move |rt| query.get(rt),
            move |_, term: String| {
                if term.trim().is_empty() {
                    return vstack(()).display_none().boxed();
                }
                let rows: Vec<_> = search
                    .matches(&term)
                    .into_iter()
                    .map(|(name, node)| {
                        button(format!("Go to {name}"))
                            .justify_start()
                            .bg(tone(look, |p| p.raised))
                            .on_click(move |cx, _| jump(cx, query, node))
                    })
                    .collect();
                if rows.is_empty() {
                    return text("No matching settings").boxed();
                }
                vstack(rows).items_stretch().gap(3.).boxed()
            },
        )
        .items_stretch()
        .flex_col();
        vstack((
            text_field(query, "Search settings")
                .label("Search settings")
                .w_full()
                .on_submit(move |cx, _| {
                    let found = query.with_untracked(cx, |q| submit.matches(q));
                    if let Some(&(_, node)) = found.first() {
                        jump(cx, query, node);
                    }
                }),
            matches,
        ))
        .items_stretch()
        .gap(3.)
    })
}
