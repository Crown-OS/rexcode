//! The project's files and an editor for one of them, or its Git changes.

pub(super) mod annotation;
mod breadcrumbs;
mod changes;
mod editor_menu;
mod filter;
mod github;
mod panes;
pub(crate) mod picture;
mod preview;
mod workspace;

use crownui::prelude::*;

use self::panes::{GAP, Measured, Panes, TREE_WIDTH};
use super::projects::{self, Projects};
use super::theme::typography::sized;
use super::theme::{self, tone};
use super::{App, accented, set};
use crate::files::{FileRow, Files};
use crate::present::Chrome;

/// How far each folder level is indented, and the width of a folder's arrow.
const INDENT: f32 = 14.0;
const ARROW: f32 = 24.0;

/// State of this view alone. It starts afresh each time the view is opened.
#[derive(Clone, Copy)]
struct Local {
    filter: Signal<String>,
    /// The listed rows that match `filter`.
    rows: Signal<Vec<FileRow>>,
    /// Copies of the choices [`Files`] keeps while the app runs.
    hide_dotfiles: Signal<bool>,
    autosave: Signal<bool>,
    panes: Signal<Panes>,
    tree: Memo<bool>,
    /// Whether the open image covers the view.
    lightbox: Signal<bool>,
}

/// The project list, over the views of the open project.
pub(super) fn view(app: App) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let projects = Projects::new(cx, &app);
        let shown = projects.shown;
        // The question about unsaved edits is asked in the editor.
        cx.effect(move |rt| {
            if ui.close_prompt.get(rt) {
                set(rt, shown, false);
            }
        });
        let list = app.clone();
        vstack((
            // The workspace has its own toolbar while the editor is open.
            // Unmount the duplicate header so it takes no vertical space.
            show(
                bind(move |rt| !ui.workspace || shown.get(rt)),
                move || projects.header(),
                || vstack(()).display_none(),
            )
            .flex_col()
            .items_stretch(),
            keyed(
                move |rt| shown.get(rt),
                move |_, shown| {
                    if shown {
                        projects::panel(list.clone(), projects).boxed()
                    } else {
                        vstack(()).display_none().boxed()
                    }
                },
            )
            .flex_col()
            .items_stretch()
            .flex_1()
            .min_h(0.0)
            .hidden(bind(move |rt| !shown.get(rt))),
            // Only hidden under the list, so the editor keeps its place.
            keyed(
                move |rt| projects.generation.get(rt),
                move |_, _| project_view(app.clone(), projects),
            )
            .flex_col()
            .items_stretch()
            .flex_1()
            .min_h(0.0)
            .hidden(bind(move |rt| shown.get(rt))),
        ))
        .items_stretch()
        .gap(if ui.workspace { 0.0 } else { 8.0 })
        .flex_1()
        .min_h(0.0)
    })
}

fn project_view(app: App, projects: Projects) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let filter = cx.signal(String::new());
        let rows = cx.signal(Vec::new());
        let panes = cx.signal(Panes::default());
        let tree = cx.memo(move |rt| {
            let blank = ui.chrome.with(rt, blank);
            let urgent = ui.close_prompt.get(rt);
            panes.get(rt).tree_shown(blank, urgent)
        });
        let (hidden, saving_alone) =
            app.controller
                .borrow()
                .as_ref()
                .map_or_else(Default::default, |controller| {
                    let files = controller.files();
                    (files.hide_dotfiles(), files.autosave())
                });
        let hide_dotfiles = cx.signal(hidden);
        let autosave = cx.signal(saving_alone);
        cx.effect(move |rt| {
            let query = filter.get(rt);
            let hide = hide_dotfiles.get(rt);
            let matching = ui.files.with(rt, |all| filter::matching(all, &query, hide));
            set(rt, rows, matching);
        });
        let local = Local {
            filter,
            rows,
            hide_dotfiles,
            autosave,
            panes,
            tree,
            lightbox: cx.signal(false),
        };
        let lightbox = picture::lightbox(app.clone(), local.lightbox);
        let changing = cx.signal(false);
        // The question about unsaved edits is asked in the editor.
        cx.effect(move |rt| {
            if ui.close_prompt.get(rt) {
                set(rt, changing, false);
            }
        });
        let changes_app = app.clone();

        // Only hidden under the changes, so the editor keeps its place.
        let row = hstack((browser(app.clone(), local), editor(app, local)))
            .items_stretch()
            .gap(bind(move |rt| {
                if tree.get(rt) && !panes.get(rt).narrow() {
                    GAP
                } else {
                    0.0
                }
            }))
            .flex_1()
            .min_w(0.0)
            .min_h(0.0)
            .overflow_hidden()
            .hidden(bind(move |rt| changing.get(rt)));

        vstack((
            if ui.workspace {
                workspace::toolbar(ui, projects, local, changing).boxed()
            } else {
                hstack((
                    button("Toggle File Tree")
                        .bg(tone(ui.scheme, |p| p.raised))
                        .on_click(move |cx, _| {
                            let shown = tree.get(cx);
                            panes.update(cx, |p| p.toggle(shown));
                        })
                        .hidden(bind(move |rt| changing.get(rt))),
                    button(bind(move |rt| {
                        if changing.get(rt) {
                            "Show Files".to_owned()
                        } else {
                            "Show Changes".to_owned()
                        }
                    }))
                    .bg(tone(ui.scheme, |p| p.raised))
                    .on_click(move |cx, _| changing.update(cx, |c| *c = !*c)),
                ))
                .gap(8.0)
                .boxed()
            },
            // Keep the editor mounted for its scroll and selection state.
            // The active pane owns the full area beneath the toolbar.
            vstack((
                Measured { view: row, panes },
                keyed(
                    move |rt| changing.get(rt),
                    move |_, shown| {
                        if shown {
                            changes::view(changes_app.clone()).boxed()
                        } else {
                            vstack(()).display_none().boxed()
                        }
                    },
                )
                .absolute()
                .inset(0.)
                .flex_col()
                .items_stretch()
                .hidden(bind(move |rt| !changing.get(rt))),
            ))
            .flex_1()
            .items_stretch()
            .min_h(0.)
            .min_w(0.),
            // Last, so that it is drawn over the rest.
            lightbox,
        ))
        .items_stretch()
        .gap(8.0)
        .px(if ui.workspace { 8.0 } else { 20.0 })
        .pb(if ui.workspace { 8.0 } else { 16.0 })
        .flex_1()
        .min_h(0.0)
    })
}

/// Whether the editor has neither a file nor anything to say about one.
fn blank(chrome: &Chrome) -> bool {
    let files = &chrome.files;
    files.path.is_none() && !files.loading && files.confirm.is_none() && files.message.is_empty()
}

fn act(app: &App, cx: &mut Cx, action: impl FnOnce(&mut Files)) {
    app.act(cx, |controller| action(controller.files_mut()));
}

fn tool(app: &App, label: &'static str, action: fn(&mut Files)) -> impl View + use<> {
    let app = app.clone();
    button(label)
        .bg(tone(app.ui.scheme, |p| p.raised))
        .on_click(move |cx, _| act(&app, cx, action))
}

fn browser(app: App, local: Local) -> impl View {
    let ui = app.ui;
    let Local {
        filter,
        rows,
        hide_dotfiles,
        panes,
        tree,
        ..
    } = local;
    if ui.workspace {
        return workspace::browser(app, local).boxed();
    }
    let list = variable_list(rows, row_key, 32.0, {
        let app = app.clone();
        move |_, item| row(app.clone(), local, item)
    })
    .flex_1()
    .min_h(0.0);
    let up = app.clone();
    let dotfiles = app.clone();

    vstack((
        hstack((
            button("Up")
                .bg(tone(ui.scheme, |p| p.raised))
                .on_click(move |cx, _| {
                    filter.set(cx, String::new());
                    act(&up, cx, Files::up);
                }),
            tool(&app, "Refresh", Files::refresh),
            button(bind(move |rt| {
                if hide_dotfiles.get(rt) {
                    "Show Dotfiles".to_owned()
                } else {
                    "Hide Dotfiles".to_owned()
                }
            }))
            .bg(tone(ui.scheme, |p| p.raised))
            .on_click(move |cx, _| {
                let hide = !hide_dotfiles.with_untracked(cx, |h| *h);
                hide_dotfiles.set(cx, hide);
                act(&dotfiles, cx, |files| files.set_hide_dotfiles(hide));
            }),
        ))
        .gap(8.0),
        text_field(filter, "Filter by name")
            .label("Filter files")
            .w_full(),
        text(bind(move |rt| {
            ui.chrome.with(rt, |c| format!("./{}", c.files.directory))
        }))
        .text_size(sized(12.0))
        .truncate(),
        text(bind(move |rt| {
            let unmatched = rows.with(rt, Vec::is_empty) && !ui.files.with(rt, Vec::is_empty);
            if unmatched && filter.with(rt, String::is_empty) {
                "Only dotfiles here.".to_owned()
            } else if unmatched {
                "No names match.".to_owned()
            } else {
                ui.chrome.with(rt, |c| c.files.listing_note.clone())
            }
        }))
        .text_size(sized(12.0))
        .text_color(tone(ui.scheme, |p| p.muted)),
        list,
    ))
    .items_stretch()
    .gap(6.0)
    .w(bind(move |rt| {
        let panes = panes.get(rt);
        match (tree.get(rt), panes.narrow()) {
            (false, _) => 0.0,
            (true, false) => TREE_WIDTH,
            (true, true) => panes.width,
        }
    }))
    .shrink(0.0)
    .min_w(0.0)
    .min_h(0.0)
    .overflow_hidden()
    .hidden(bind(move |rt| !tree.get(rt)))
    .boxed()
}

fn row_key(row: &FileRow) -> String {
    row.path.clone()
}

fn row_label(row: &FileRow) -> String {
    let mut label = row.name.clone();
    for detail in [row.git, &row.note] {
        if !detail.is_empty() {
            label.push_str(" · ");
            label.push_str(detail);
        }
    }
    label
}

fn row(app: App, local: Local, item: Signal<FileRow>) -> impl View {
    let ui = app.ui;
    let Local { filter, panes, .. } = local;
    let toggle = app.clone();
    // Files line up with the names of folders, past their arrows.
    let indent = vstack(())
        .w(bind(move |rt| {
            item.with(rt, |row| {
                let arrow = if row.directory { 0.0 } else { ARROW + 4.0 };
                row.depth as f32 * INDENT + arrow
            })
        }))
        .shrink(0.0);
    let arrow = button(bind(move |rt| {
        item.with(rt, |row| if row.expanded { "▾" } else { "▸" }.to_owned())
    }))
    .label(bind(move |rt| {
        item.with(rt, |row| {
            let verb = if row.expanded { "Collapse" } else { "Expand" };
            format!("{verb} {}", row.path)
        })
    }))
    .w(ARROW)
    .shrink(0.0)
    .bg(tone(ui.scheme, |p| p.window))
    .on_click(move |cx, _| {
        let path = item.with_untracked(cx, |row| row.path.clone());
        act(&toggle, cx, |files| files.toggle(&path));
    })
    .hidden(bind(move |rt| !item.with(rt, |row| row.directory)));
    let name = button(bind(move |rt| item.with(rt, row_label)))
        .justify_start()
        .flex_1()
        .min_w(0.0)
        .bg(bind(move |rt| {
            let palette = theme::palette(ui.scheme.get(rt));
            if item.with(rt, |row| row.selected) {
                palette.raised
            } else {
                palette.window
            }
        }))
        .on_click(move |cx, _| {
            let (path, directory) =
                item.with_untracked(cx, |row| (row.path.clone(), row.directory));
            open_path(cx, &app, filter, panes, path, directory);
        });

    vstack(hstack((indent, arrow, name)).items_center().gap(4.0))
        .items_stretch()
        .pb(2.0)
}

fn open_path(
    cx: &mut Cx,
    app: &App,
    filter: Signal<String>,
    panes: Signal<Panes>,
    path: String,
    directory: bool,
) {
    let ui = app.ui;
    if directory {
        filter.set(cx, String::new());
        act(app, cx, |files| files.enter(&path));
        return;
    }
    // Going back to the open file from a narrow tree is not a reload.
    let back = panes.with_untracked(cx, |p| p.narrow())
        && ui
            .chrome
            .with_untracked(cx, |c| c.files.path.as_deref() == Some(path.as_str()));
    panes.update(cx, Panes::picked);
    act(app, cx, |files| {
        if back {
            files.mark(&path);
        } else {
            files.select(&path);
        }
    });
}

fn editor(app: App, local: Local) -> impl View {
    let ui = app.ui;
    let Local {
        autosave,
        panes,
        tree,
        lightbox,
        ..
    } = local;
    // Under a narrow tree the editor is only hidden, at its full width, so
    // that its text is not laid out again and keeps its place.
    let covered = move |rt: &mut Runtime| tree.get(rt) && panes.get(rt).narrow();
    let flex = move |rt: &mut Runtime| if covered(rt) { 0.0 } else { 1.0 };
    vstack((
        text("Select a file to edit it.")
            .font_semibold()
            .truncate()
            .hidden(bind(move |rt| {
                ui.workspace || ui.chrome.with(rt, |c| c.files.path.is_some())
            })),
        breadcrumbs::view(app.clone(), local),
        text(bind(move |rt| {
            ui.chrome.with(rt, |c| {
                if c.files.loading {
                    "Opening…".to_owned()
                } else {
                    c.files.message.clone()
                }
            })
        }))
        .text_size(sized(12.0)),
        close_question(app.clone()),
        confirmation(app.clone()),
        conflict(app.clone()),
        contents(app.clone(), autosave, lightbox),
        annotation::view(app),
    ))
    .items_stretch()
    .gap(8.0)
    .grow(bind(flex))
    .shrink(bind(flex))
    .basis(bind(move |rt| {
        if covered(rt) {
            panes.get(rt).width
        } else {
            0.0
        }
    }))
    .min_w(0.0)
    .min_h(0.0)
    .hidden(bind(covered))
}

/// Shown before anything replaces unsaved edits.
fn confirmation(app: App) -> impl View {
    let ui = app.ui;
    keyed(
        move |rt| ui.chrome.with(rt, |c| c.files.confirm.clone()),
        move |_, path| {
            let Some(path) = path else {
                return vstack(()).display_none().boxed();
            };
            hstack((
                text(format!("Discard unsaved changes and open {path}?"))
                    .flex_1()
                    .min_w(0.0),
                tool(&app, "Keep editing", Files::keep),
                tool(&app, "Discard changes", Files::discard),
            ))
            .items_center()
            .gap(8.0)
            .p(10.0)
            .rounded(8.0)
            .bg(tone(ui.scheme, |p| p.warning))
            .text_color(tone(ui.scheme, |p| p.on_warning))
            .boxed()
        },
    )
    .shrink(0.0)
}

fn conflict(app: App) -> impl View {
    let ui = app.ui;
    keyed(
        move |rt| ui.chrome.with(rt, |c| c.files.conflicted),
        move |_, conflicted| {
            if !conflicted {
                return vstack(()).display_none().boxed();
            }
            hstack((
                text("File changed on disk.").flex_1().min_w(0.0),
                tool(&app, "Reload from disk", Files::reload),
                tool(&app, "Overwrite disk", Files::overwrite),
            ))
            .items_center()
            .gap(8.0)
            .p(10.0)
            .rounded(8.0)
            .bg(tone(ui.scheme, |p| p.warning))
            .text_color(tone(ui.scheme, |p| p.on_warning))
            .boxed()
        },
    )
    .shrink(0.0)
}

/// Built anew for each file, so scroll position and caret do not carry over.
fn contents(app: App, autosave: Signal<bool>, lightbox: Signal<bool>) -> impl View {
    let ui = app.ui;
    keyed(
        move |rt| {
            ui.chrome
                .with(rt, |c| (c.files.path.clone(), c.files.picture))
        },
        move |cx, (path, image)| {
            let Some(path) = path else {
                if ui.workspace {
                    return workspace::empty_editor(ui).boxed();
                }
                return vstack(()).flex_1().boxed();
            };
            if image.is_some() {
                return picture::viewer(app.clone(), lightbox).boxed();
            }
            let edit = app.clone();
            let submit = app.clone();
            let toggle = app.clone();
            let handle = TextAreaHandle::new(cx);
            let editor = text_area(ui.file_text, "Empty file")
                .configure(|kind| kind.handle(handle))
                .label("File contents")
                .modifier(crate::ui::theme::typography::code_font())
                .text_size(crate::ui::theme::typography::code_size())
                .w_full()
                .flex_1()
                .min_h(0.0)
                .bg(tone(ui.scheme, |p| p.surface))
                .border(1.0)
                .border_color(tone(ui.scheme, |p| p.border))
                .on_input(move |cx, _| {
                    let text = ui.file_text.get(cx);
                    let mut dirty = None;
                    if let Some(controller) = edit.controller.borrow_mut().as_mut() {
                        let files = controller.files_mut();
                        files.edit(text);
                        dirty = Some(files.dirty());
                    }
                    // Avoid publishing everything on each keystroke.
                    if let Some(dirty) = dirty
                        && ui.chrome.with_untracked(cx, |c| {
                            c.files.dirty != dirty || !c.files.message.is_empty()
                        })
                    {
                        ui.chrome.update(cx, |c| {
                            c.files.dirty = dirty;
                            c.files.message.clear();
                        });
                    }
                })
                .on_submit(move |cx, _| act(&submit, cx, Files::save));
            let editor = editor_menu::view(cx, editor, handle, ui.file_text);
            vstack((
                preview::view(cx, ui.scheme, ui.file_text, &path, editor),
                hstack((
                    text("Ctrl+Enter saves")
                        .text_size(sized(12.0))
                        .text_color(tone(ui.scheme, |p| p.muted))
                        .truncate()
                        .min_w(0.0),
                    spacer(),
                    button(bind(move |rt| {
                        if autosave.get(rt) {
                            "Autosave: On".to_owned()
                        } else {
                            "Autosave: Off".to_owned()
                        }
                    }))
                    .bg(tone(ui.scheme, |p| p.raised))
                    .on_click(move |cx, _| {
                        let on = !autosave.with_untracked(cx, |a| *a);
                        autosave.set(cx, on);
                        act(&toggle, cx, |files| files.set_autosave(on));
                    }),
                    tool(&app, "Reload", Files::reload),
                    accented(button("Save"), ui.scheme)
                        .disabled(bind(move |rt| {
                            ui.chrome.with(rt, |c| {
                                let files = &c.files;
                                !files.dirty || files.saving || files.conflicted
                            })
                        }))
                        .on_click({
                            let app = app.clone();
                            move |cx, _| act(&app, cx, Files::save)
                        }),
                ))
                .items_center()
                .gap(8.0),
            ))
            .items_stretch()
            .gap(8.0)
            .flex_1()
            .min_h(0.0)
            .boxed()
        },
    )
    .flex_1()
    .min_h(0.0)
}

fn close_question(app: App) -> impl View {
    let ui = app.ui;
    keyed(
        move |rt| {
            ui.close_prompt.get(rt) && ui.chrome.with(rt, |c| c.files.dirty || c.files.saving)
        },
        move |_, shown| {
            if !shown {
                return vstack(()).display_none().boxed();
            }
            let discard = app.clone();
            hstack((
                text("Save edits before closing?").flex_1().min_w(0.0),
                button("Keep editing").on_click(move |cx, _| ui.close_prompt.set(cx, false)),
                button("Discard and close")
                    .disabled(bind(move |rt| ui.chrome.with(rt, |c| c.files.saving)))
                    .on_click(move |cx, _| {
                        act(&discard, cx, Files::discard_before_close);
                        cx.request_close();
                    }),
            ))
            .gap(8.0)
            .items_center()
            .boxed()
        },
    )
}
