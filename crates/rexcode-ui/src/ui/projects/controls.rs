//! The list's search, renaming in place and the question before removing.

use crownui::ext::{Key, NamedKey, NodeId};
use crownui::kit::dialog;
use crownui::prelude::*;

use super::{Item, Projects};
use crate::ui::markdown::mounted;
use crate::ui::theme::tone;
use crate::ui::{App, accented, set};

/// What lasts only as long as the list is shown.
#[derive(Clone, Copy)]
pub(super) struct Panel {
    pub(super) query: Signal<String>,
    /// The projects that match the search.
    pub(super) visible: Signal<Vec<Item>>,
    pub(super) renaming: Signal<Option<u64>>,
    draft: Signal<String>,
    removing: Signal<Option<u64>>,
    pub(super) confirming: Signal<bool>,
}

impl Panel {
    pub(super) fn new(cx: &mut Cx, projects: Projects) -> Self {
        let panel = Self {
            query: cx.signal(String::new()),
            visible: cx.signal(Vec::new()),
            renaming: cx.signal(None),
            draft: cx.signal(String::new()),
            removing: cx.signal(None),
            confirming: cx.signal(false),
        };
        cx.effect(move |rt| {
            let needle = panel.query.with(rt, |query| query.trim().to_lowercase());
            let found = projects.items.with(rt, |items| {
                let matching = items.iter().filter(|item| item.haystack.contains(&needle));
                matching.cloned().collect::<Vec<_>>()
            });
            set(rt, panel.visible, found);
        });
        // A row rebuilt by the search must not take the keyboard from it.
        cx.effect(move |rt| {
            panel.query.with(rt, |_| ());
            set(rt, panel.renaming, None);
        });
        panel
    }

    pub(super) fn start_rename(self, cx: &mut Cx, id: u64, name: String) {
        self.draft.set(cx, name);
        self.renaming.set(cx, Some(id));
    }

    pub(super) fn ask_remove(self, cx: &mut Cx, id: u64) {
        self.removing.set(cx, Some(id));
        self.confirming.set(cx, true);
    }

    /// Closes the editor and gives the keyboard back to the button that opened it.
    fn end_rename(self, cx: &mut Cx, opener: Signal<Option<NodeId>>) {
        self.renaming.set(cx, None);
        if let Some(node) = opener.with_untracked(cx, |node| *node) {
            cx.request_focus(node);
        }
    }

    fn save_name(
        self,
        cx: &mut Cx,
        app: &App,
        projects: Projects,
        id: u64,
        opener: Signal<Option<NodeId>>,
    ) {
        let name = self.draft.get(cx).trim().to_owned();
        if name.is_empty() {
            return;
        }
        if projects.change(cx, app, |registry| registry.rename(id, &name)) {
            // The form below must not put the old name back.
            if projects.editing.with_untracked(cx, |e| *e == Some(id)) {
                projects.name.set(cx, name);
            }
            self.end_rename(cx, opener);
        }
    }
}

/// The name of a project, as a field.
pub(super) fn name_editor(
    app: App,
    projects: Projects,
    panel: Panel,
    id: u64,
    item: Signal<Item>,
    opener: Signal<Option<NodeId>>,
) -> impl View {
    let save = app.clone();
    let field = text_area(panel.draft, "Name")
        .configure(|kind| kind.submit_on_enter(true))
        .h(38.0)
        .max_h(38.0)
        .label(bind(move |rt| {
            item.with(rt, |i| format!("Name for {}", i.name))
        }))
        .flex_1()
        .min_w(0.0)
        .on_submit(move |cx, _| panel.save_name(cx, &app, projects, id, opener))
        .on_key_down(move |cx, event| {
            if event.key == Key::Named(NamedKey::Escape) {
                event.prevent_default();
                event.stop_propagation();
                panel.end_rename(cx, opener);
            }
        });
    hstack((
        mounted(field, |cx, node| cx.request_focus(node))
            .flex_1()
            .min_w(0.0),
        button("Save")
            .label("Save name")
            .disabled(bind(move |rt| {
                panel.draft.with(rt, |name| name.trim().is_empty())
            }))
            .on_click(move |cx, _| panel.save_name(cx, &save, projects, id, opener)),
        button("Cancel")
            .label("Cancel rename")
            .on_click(move |cx, _| panel.end_rename(cx, opener)),
    ))
    .items_center()
    .gap(6.0)
}

/// Asks before a project is forgotten.
pub(super) fn confirm_removal(app: App, projects: Projects, panel: Panel) -> impl View {
    let look = projects.look;
    dialog(panel.confirming, move || {
        let app = app.clone();
        component(move |cx| {
            let id = panel.removing.with_untracked(cx, |id| *id);
            let found = id.and_then(|id| {
                let controller = app.controller.borrow();
                controller.as_ref()?.projects().get(id).cloned()
            });
            let (name, root) = found.map_or_else(Default::default, |project| {
                (project.name, project.root.display().to_string())
            });
            vstack((
                text(format!("Remove “{name}”?"))
                    .role(Role::Heading)
                    .font_semibold(),
                text(format!(
                    "The folder {root} stays on this computer with all its files. \
                     Rexcode only removes it from the project list."
                )),
                hstack((
                    // First, so that it is where the keyboard starts.
                    button("Cancel")
                        .label("Cancel removal")
                        .bg(tone(look, |p| p.raised))
                        .on_click(move |cx, _| panel.confirming.set(cx, false)),
                    accented(button("Remove project"), look).on_click(move |cx, _| {
                        panel.confirming.set(cx, false);
                        let Some(id) = id else { return };
                        let removed = projects.change(cx, &app, |registry| {
                            registry.remove(id);
                            Ok(())
                        });
                        if removed && projects.editing.with_untracked(cx, |e| *e == Some(id)) {
                            projects.clear_form(cx);
                        }
                    }),
                ))
                .gap(8.0),
            ))
            .items_stretch()
            .w(380.0)
            .gap(12.0)
        })
    })
}
