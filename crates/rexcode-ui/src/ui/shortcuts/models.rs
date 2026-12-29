//! Local model history. A model name is only meaningful with its provider.
//! No account data or project paths are copied into the menu.

use super::{Agent, App, Choice, Picks, sized, tone};
use crate::ui::markdown::mounted;
use crate::ui::provider_mark;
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
    let query = query.trim();
    if query.is_empty() {
        return (0..rows.len()).collect();
    }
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
            self.close(cx);
        }
    }

    fn close(self, cx: &mut Cx) {
        if let Some(id) = self.toggle.get(cx) {
            cx.request_focus(id);
        }
        self.opened.set(cx, false);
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
    const PITCH: f32 = 32.0;
    const VISIBLE: usize = 4;
    let list = lazy_list(count, revision, PITCH, move |cx, index| {
        let at = found.with_untracked(cx, |v| v.get(index).copied());
        vstack(at.map(|i| {
            // Retain the shared catalog and the row index, not a second copy of
            // each visible model ID and its folded search key.
            let values = Rc::clone(&values);
            let row = &values[i];
            hstack((
                provider_mark::mark(row.agent, 16.0, 1.0),
                text(row.model.clone()).truncate().min_w(0.0).flex_1(),
                text(row.agent.name())
                    .text_color(tone(picker.scheme, |p| p.muted))
                    .text_size(sized(12.0))
                    .shrink(0.0),
            ))
            .role(Role::Button)
            .label(format!("{} · {}", row.agent.name(), row.model))
            .focusable(true)
            .cursor(CursorIcon::Pointer)
            .items_center()
            .gap(8.0)
            .px(8.0)
            .rounded(8.0)
            .h(PITCH - 2.0)
            .text_size(sized(13.0))
            .text_color(tone(picker.scheme, |p| p.text))
            .bg(bind(move |rt| {
                if picker.active.get(rt) == index {
                    palette(picker.scheme.get(rt)).raised
                } else {
                    TRANSPARENT
                }
            }))
            .on_focus(move |cx, _| picker.active.set(cx, index))
            .on_pointer_move(move |cx, _| {
                if picker.active.get(cx) != index {
                    picker.active.set(cx, index);
                }
            })
            .on_click(move |cx, _| picker.choose(cx, &values[i]))
        }))
        .items_stretch()
    })
    .scroll_handle(handle)
    .h(bind(move |rt| PITCH * count.get(rt).min(VISIBLE) as f32));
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
        .text_size(sized(12.))
        .text_color(tone(picker.scheme, |p| p.muted)),
    ))
    .items_stretch()
    .gap(4.)
    .on_key_down(move |cx, e| {
        if !e.modifiers.is_empty() {
            return;
        }
        if e.key == Key::Named(NamedKey::Escape) {
            e.prevent_default();
            e.stop_propagation();
            picker.close(cx);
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
            Key::Named(NamedKey::PageDown) => (at + VISIBLE).min(n - 1),
            Key::Named(NamedKey::PageUp) => at.saturating_sub(VISIBLE),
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

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, ensure};
    use crownui::ext::Ui;
    use semantics::{SemanticId, UiAction};
    use std::time::Duration;

    struct Window {
        ui: Ui,
        layout: view::LayoutState<taffy_layout::TaffyEngine>,
        text: view::TextCache<graphics::RecordingTextSystem>,
    }
    impl Window {
        fn new(count: usize) -> Self {
            let mut ui = Ui::new(component(move |cx| {
                let picks = Picks {
                    agent: cx.signal(Some(0)),
                    model: cx.signal(String::new()),
                    loaded: cx.signal(None),
                };
                let scheme = cx.signal(Look {
                    scheme: ColorScheme::Light,
                    accent: None,
                    weight: Default::default(),
                    hide_emails: false,
                });
                let picker = Picker {
                    picks,
                    scheme,
                    opened: cx.signal(true),
                    active: cx.signal(0),
                    toggle: cx.signal(None),
                };
                let rows = catalog((0..count).map(|index| Choice {
                    agent: Some(Agent::Codex),
                    model: format!("model-{index:04}"),
                }));
                vstack((
                    menu(cx, picker, rows.into()),
                    text(bind(move |rt| format!("Pick {}", picks.model.get(rt)))),
                ))
                .items_stretch()
            }));
            ui.set_viewport(Size::new(420., 320.));
            Self {
                ui,
                layout: view::LayoutState::new(taffy_layout::TaffyEngine::new()),
                text: view::TextCache::new(graphics::RecordingTextSystem),
            }
        }
        fn render(&mut self) -> Vec<(SemanticId, Role, String, Rect)> {
            for _ in 0..4 {
                self.ui.update(Duration::from_millis(16));
                self.ui.layout(&mut self.layout, &mut self.text);
                let _ = self.ui.take_frame();
                self.text.finish_frame();
            }
            let tree = self.ui.semantic_tree();
            let mut stack: Vec<_> = tree.root().into_iter().collect();
            let mut rows = Vec::new();
            while let Some(id) = stack.pop() {
                if let Some(n) = tree.get(id) {
                    stack.extend(n.children.iter().copied());
                    if let Some(name) = &n.name {
                        rows.push((id, n.role, name.clone(), n.bounds));
                    }
                }
            }
            rows
        }
        fn key(&mut self, key: &str) -> anyhow::Result<()> {
            let id = self.ui.focused_semantic_id().context("no focus")?;
            self.ui.perform(
                id,
                &UiAction::PressKey {
                    keybind: key.parse().map_err(|e| anyhow::anyhow!("{e:?}"))?,
                },
            )?;
            Ok(())
        }
        fn check(&mut self, index: usize, count: usize) -> anyhow::Result<()> {
            let nodes = self.render();
            let needle = format!("Codex · model-{index:04}");
            let (_, _, _, row) = nodes
                .iter()
                .find(|(_, role, n, _)| *role == Role::Button && n == &needle)
                .with_context(|| format!("not mounted: {needle}"))?;
            let top = nodes
                .iter()
                .find(|(_, _, n, _)| n == "Search saved models")
                .context("no search field")?
                .3
                .max_y();
            let bottom = nodes
                .iter()
                .find(|(_, _, n, _)| n == &format!("{} of {count}", index + 1))
                .context("wrong selection")?
                .3
                .min_y();
            ensure!(
                row.min_y() >= top && row.max_y() <= bottom && row.size.height > 0.,
                "{needle} at {row:?} outside {top}..{bottom}"
            );
            let held = nodes
                .iter()
                .filter(|(_, role, n, _)| *role == Role::Button && n.starts_with("Codex · "))
                .count();
            ensure!(held <= 16, "unexpected retained row count {held}");
            Ok(())
        }
    }

    #[test]
    fn saved_model_keys_wrap_to_the_last_of_thousands_and_choose_it() -> anyhow::Result<()> {
        let mut view = Window::new(3000);
        view.check(0, 3000)?;
        view.key("ArrowUp")?;
        view.check(2999, 3000)?;
        view.key("Enter")?;
        assert!(
            view.render()
                .iter()
                .any(|(_, _, n, _)| n == "Pick model-2999")
        );
        Ok(())
    }

    #[test]
    fn page_keys_move_one_viewport_and_clamp() -> anyhow::Result<()> {
        let mut view = Window::new(6);
        view.check(0, 6)?;
        for (key, index) in [
            ("PageDown", 4),
            ("PageDown", 5),
            ("PageUp", 1),
            ("PageUp", 0),
        ] {
            view.key(key)?;
            view.check(index, 6)?;
        }
        Ok(())
    }

    #[test]
    fn saved_model_keys_keep_each_row_in_view() -> anyhow::Result<()> {
        let mut view = Window::new(48);
        for i in 0..48 {
            view.check(i, 48)?;
            view.key("ArrowDown")?;
        }
        view.check(0, 48)
    }
}
