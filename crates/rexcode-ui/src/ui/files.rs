//! The project's files and an editor for one of them.

use crownui::prelude::*;

use super::theme::{self, tone};
use super::{App, accented};
use crate::files::{FileRow, Files};

pub(super) fn view(app: App) -> impl View {
    hstack((browser(app.clone()), editor(app)))
        .items_stretch()
        .gap(12.0)
        .px(20.0)
        .pb(16.0)
        .flex_1()
        .min_h(0.0)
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

fn browser(app: App) -> impl View {
    let ui = app.ui;
    let list = variable_list(ui.files, row_key, 32.0, {
        let app = app.clone();
        move |_, item| row(app.clone(), item)
    })
    .flex_1()
    .min_h(0.0);

    vstack((
        hstack((
            tool(&app, "Up", Files::up),
            tool(&app, "Refresh", Files::refresh),
        ))
        .gap(8.0),
        text(bind(move |rt| {
            ui.chrome.with(rt, |c| format!("./{}", c.files.directory))
        }))
        .text_size(12.0)
        .truncate(),
        text(bind(move |rt| {
            ui.chrome.with(rt, |c| c.files.listing_note.clone())
        }))
        .text_size(12.0)
        .text_color(tone(ui.scheme, |p| p.muted)),
        list,
    ))
    .items_stretch()
    .gap(6.0)
    .w(240.0)
    .shrink(0.0)
    .min_h(0.0)
}

fn row_key(row: &FileRow) -> String {
    row.path.clone()
}

fn row(app: App, item: Signal<FileRow>) -> impl View {
    let ui = app.ui;
    vstack(
        button(bind(move |rt| {
            item.with(rt, |row| match row.git {
                "" => row.name.clone(),
                git => format!("{} · {git}", row.name),
            })
        }))
        .justify_start()
        .bg(bind(move |rt| {
            let palette = theme::palette(ui.scheme.get(rt));
            let path = item.with(rt, |row| row.path.clone());
            let open = ui
                .chrome
                .with(rt, |c| c.files.path.as_deref() == Some(path.as_str()));
            if open { palette.raised } else { palette.window }
        }))
        .on_click(move |cx, _| {
            let (path, directory) =
                item.with_untracked(cx, |row| (row.path.clone(), row.directory));
            act(&app, cx, |files| {
                if directory {
                    files.enter(&path);
                } else {
                    files.select(&path);
                }
            });
        }),
    )
    .items_stretch()
    .pb(2.0)
}

fn editor(app: App) -> impl View {
    let ui = app.ui;
    vstack((
        text(bind(move |rt| {
            ui.chrome.with(rt, |c| {
                let files = &c.files;
                let Some(path) = &files.path else {
                    return "Select a file to edit it.".to_owned();
                };
                let state = if files.saving {
                    " · Saving…"
                } else if files.dirty {
                    " · Unsaved changes"
                } else {
                    ""
                };
                format!("{path}{state}")
            })
        }))
        .font_semibold()
        .truncate(),
        text(bind(move |rt| {
            ui.chrome.with(rt, |c| {
                if c.files.loading {
                    "Opening…".to_owned()
                } else {
                    c.files.message.clone()
                }
            })
        }))
        .text_size(12.0),
        close_question(app.clone()),
        confirmation(app.clone()),
        conflict(app.clone()),
        contents(app),
    ))
    .items_stretch()
    .gap(8.0)
    .flex_1()
    .min_w(0.0)
    .min_h(0.0)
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
                text("Save conflict.").flex_1().min_w(0.0),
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
fn contents(app: App) -> impl View {
    let ui = app.ui;
    keyed(
        move |rt| ui.chrome.with(rt, |c| c.files.path.clone()),
        move |_, path| {
            if path.is_none() {
                return vstack(()).flex_1().boxed();
            }
            let edit = app.clone();
            let submit = app.clone();
            vstack((
                text_area(ui.file_text, "Empty file")
                    .label("File contents")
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
                    .on_submit(move |cx, _| act(&submit, cx, Files::save)),
                hstack((
                    text("Ctrl+Enter saves")
                        .text_size(12.0)
                        .text_color(tone(ui.scheme, |p| p.muted)),
                    spacer(),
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
