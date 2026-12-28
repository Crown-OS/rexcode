//! Local model history. A model name is only meaningful with its provider.
//! No account data or project paths are copied into the menu.

use super::{Agent, App, Choice, Picks, sized, tone};
use crate::ui::markdown::mounted;
use crate::ui::theme::{Look, palette};
use crownui::ext::{Key, NamedKey};
use crownui::prelude::*;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    agent: Agent,
    model: String,
    folded: String,
}

fn catalog(saved: impl IntoIterator<Item = Choice>) -> Vec<Row> {
    let mut rows = Vec::new();
    for choice in saved {
        let Some(agent) = choice.agent else { continue };
        if choice.model.trim().is_empty() || choice.binding().is_err() {
            continue;
        }
        let model = choice.model.trim().to_owned();
        rows.push(Row {
            agent,
            folded: format!("{} {}", agent.name(), model).to_ascii_lowercase(),
            model,
        });
    }
    rows.sort_unstable_by(|a, b| a.folded.cmp(&b.folded).then(a.model.cmp(&b.model)));
    rows.dedup();
    rows
}

fn search(rows: &[Row], query: &str) -> Vec<usize> {
    let query = query.to_ascii_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    rows.iter()
        .enumerate()
        .filter(|(_, row)| terms.iter().all(|part| row.folded.contains(part)))
        .map(|(i, _)| i)
        .collect()
}

#[derive(Clone, Copy)]
struct Picker {
    picks: Picks,
    opened: Signal<bool>,
    toggle: Signal<Option<crownui::ext::NodeId>>,
    active: Signal<usize>,
    scheme: Signal<Look>,
}

impl Picker {
    fn choose(self, cx: &mut Cx, row: &Row) {
        if let Some(index) = Agent::ALL.iter().position(|a| *a == row.agent) {
            self.picks.agent.set(cx, Some(index + 1));
            self.picks.model.set(cx, row.model.clone());
            if let Some(id) = self.toggle.get(cx) {
                cx.request_focus(id);
            }
            self.opened.set(cx, false);
        }
    }
}

pub(super) fn view(app: App, picks: Picks) -> impl View {
    component(move |cx| {
        let scheme = app.ui.scheme;
        let opened = cx.signal(false);
        let toggle = cx.signal(None);
        let controller = app.controller.clone();
        let panel = keyed(
            move |rt| opened.get(rt),
            move |cx, shown| {
                if !shown {
                    return vstack(()).display_none().boxed();
                }
                let saved = controller
                    .borrow()
                    .as_ref()
                    .and_then(|c| c.index())
                    .map(crate::new_chat::models);
                let rows = match saved {
                    Some(Ok(saved)) => catalog(saved),
                    _ => return text("Could not load saved models").boxed(),
                };
                if rows.is_empty() {
                    return text("No saved models yet. Enter a model above.")
                        .text_size(sized(12.))
                        .boxed();
                }
                let picker = Picker {
                    picks,
                    opened,
                    toggle,
                    scheme,
                    active: cx.signal(0),
                };
                menu(cx, picker, rows.into()).boxed()
            },
        )
        .flex_col()
        .items_stretch();
        vstack((
            mounted(
                button(bind(move |rt| {
                    if opened.get(rt) {
                        "Close saved models"
                    } else {
                        "Saved models"
                    }
                    .to_owned()
                }))
                .bg(tone(scheme, |p| p.raised))
                .on_click(move |cx, _| opened.update(cx, |v| *v = !*v)),
                move |cx, id| toggle.set(cx, Some(id)),
            ),
            panel,
        ))
        .items_stretch()
    })
}

fn menu(cx: &mut Cx, picker: Picker, rows: Rc<[Row]>) -> impl View + use<> {
    let query = cx.signal(String::new());
    let found = cx.signal(Vec::<usize>::new());
    let count = cx.signal(0usize);
    let revision = cx.signal(0u64);
    let handle = ScrollHandle::new(cx);
    let catalog = rows.clone();
    cx.effect(move |rt| {
        let matching = query.with(rt, |q| search(&catalog, q));
        picker.active.set(rt, 0);
        count.set(rt, matching.len());
        found.set(rt, matching);
        revision.update(rt, |v| *v = v.wrapping_add(1));
        handle.scroll_to_offset(rt, Vector::ZERO);
    });
    let values = rows.clone();
    let list = lazy_list(count, revision, 30., move |cx, index| {
        let at = found.with_untracked(cx, |v| v.get(index).copied());
        vstack(at.and_then(|i| values.get(i)).map(|row| {
            let row = row.clone();
            let label = format!("{} · {}", row.agent.name(), row.model);
            button(label.clone())
                .label(label)
                .justify_start()
                .h(29.)
                .bg(bind(move |rt| {
                    let look = palette(picker.scheme.get(rt));
                    if picker.active.get(rt) == index {
                        look.accent
                    } else {
                        look.raised
                    }
                }))
                .text_color(bind(move |rt| {
                    let look = palette(picker.scheme.get(rt));
                    if picker.active.get(rt) == index {
                        look.on_accent
                    } else {
                        look.text
                    }
                }))
                .on_click(move |cx, _| picker.choose(cx, &row))
        }))
        .items_stretch()
    })
    .scroll_handle(handle)
    .h(120.);
    vstack((
        mounted(
            text_field(query, "Model or provider")
                .label("Search saved models")
                .w_full()
                .on_submit(move |cx, _| {
                    let at = picker.active.with_untracked(cx, |v| *v);
                    if let Some(i) = found.with_untracked(cx, |v| v.get(at).copied()) {
                        picker.choose(cx, &rows[i]);
                    }
                }),
            |cx, id| cx.request_focus(id),
        ),
        list,
        text(bind(move |rt| match count.get(rt) {
            0 => "No matching models".to_owned(),
            n => format!("{} of {n}", picker.active.get(rt) + 1),
        }))
        .text_size(sized(12.)),
    ))
    .items_stretch()
    .gap(3.)
    .on_key_down(move |cx, e| {
        if !e.modifiers.is_empty() {
            return;
        }
        let n = count.with_untracked(cx, |n| *n);
        if n == 0 {
            return;
        }
        let at = picker.active.with_untracked(cx, |a| *a);
        let next = match e.key {
            Key::Named(NamedKey::ArrowDown) => (at + 1) % n,
            Key::Named(NamedKey::ArrowUp) => (at + n - 1) % n,
            _ => return,
        };
        e.prevent_default();
        picker.active.set(cx, next);
        handle.ensure_visible(cx, next);
    })
}

#[test]
fn model_search_finds_providers_and_keeps_namesakes_distinct() {
    let rows = catalog(
        [Agent::Codex, Agent::Claude, Agent::Claude, Agent::Mock].map(|a| Choice {
            agent: Some(a),
            model: "same".into(),
        }),
    );
    assert_eq!(rows.len(), 2);
    assert_eq!(search(&rows, "same CODEX"), [1]);
    assert_eq!(search(&rows, "claude"), [0]);
    assert_eq!(search(&rows, "same"), [0, 1]);
    assert!(search(&rows, "missing").is_empty());
}
