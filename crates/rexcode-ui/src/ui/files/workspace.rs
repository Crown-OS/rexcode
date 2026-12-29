//! Workspace Files pane. The tree follows Zeron's ds/file_tree.luau metrics.
use super::{
    App, FileRow, Files, INDENT, Local, Projects, TREE_WIDTH, act, blank, open_path, row_key,
    sized, theme, tone,
};
use crate::ui::Signals;
use crownui::ext::{Key, NamedKey};
use crownui::kit::{icon_colored, icons, tooltip};
use crownui::prelude::*;

const ROW: f32 = 26.0;
const CHEVRON: f32 = 16.0;

fn action(
    label: &'static str,
    glyph: &'static str,
    click: impl Fn(&mut Cx) + 'static,
) -> impl View {
    tooltip(
        label,
        hstack(icon_colored(glyph, 1.7, |t| t.text.icon).size(15.0))
            .label(label)
            .role(Role::Button)
            .focusable(true)
            .cursor(CursorIcon::Pointer)
            .size(28.0)
            .rounded(7.0)
            .items_center()
            .justify_center()
            .hover(|s| s.bg(Color::new(0.5, 0.5, 0.5, 0.12)))
            .active(|s| s.bg(Color::new(0.5, 0.5, 0.5, 0.18)))
            .on_click(move |cx, _| click(cx)),
    )
}

pub(super) fn toolbar(
    ui: Signals,
    projects: Projects,
    local: Local,
    changing: Signal<bool>,
) -> impl View {
    hstack((
        vstack(projects.header())
            .items_stretch()
            .flex_1()
            .min_w(0.0),
        vstack(action("Toggle File Tree", icons::PANEL_LEFT, move |cx| {
            let shown = local.tree.get(cx);
            local.panes.update(cx, |p| p.toggle(shown));
        }))
        .hidden(bind(move |rt| changing.get(rt))),
        keyed(
            move |rt| changing.get(rt),
            move |_, changes| {
                let (label, glyph) = if changes {
                    ("Show Files", icons::FILES)
                } else {
                    ("Show Changes", icons::GIT_COMPARE)
                };
                action(label, glyph, move |cx| changing.set(cx, !changes))
            },
        ),
    ))
    .items_center()
    .gap(4.0)
    .pt(8.0)
    .pb(6.0)
    .pr(4.0)
    .text_size(sized(13.0))
    .text_color(tone(ui.scheme, |p| p.text))
}

pub(super) fn empty_editor(ui: Signals) -> impl View {
    vstack(
        vstack((
            icon_colored(icons::FILE_TEXT, 1.4, |t| t.text.icon_muted).size(30.0),
            text("Select a file to edit it.")
                .text_size(sized(13.0))
                .text_color(tone(ui.scheme, |p| p.muted)),
        ))
        .items_center()
        .gap(12.0)
        .hidden(bind(move |rt| !ui.chrome.with(rt, blank))),
    )
    .items_center()
    .justify_center()
    .flex_1()
    .min_h(0.0)
}

fn filter_field(app: App, local: Local) -> impl View {
    let ui = app.ui;
    let filter = local.filter;
    hstack((
        icon_colored(icons::SEARCH, 1.7, |t| t.text.icon_muted)
            .size(14.0)
            .shrink(0.0),
        text_field(filter, "Filter by name")
            .label("Filter files")
            .bg(TRANSPARENT)
            .px(0.0)
            .py(0.0)
            .text_size(sized(13.0))
            .h(28.0)
            .flex_1()
            .min_w(0.0)
            .on_key_down(move |cx, event| {
                if event.key == Key::Named(NamedKey::Escape)
                    && !filter.with_untracked(cx, String::is_empty)
                {
                    event.prevent_default();
                    event.stop_propagation();
                    filter.set(cx, String::new());
                }
            })
            .on_submit(move |cx, _| {
                let all = filter.with_untracked(cx, String::is_empty);
                let first = local.rows.with_untracked(cx, |rows| {
                    rows.iter()
                        .find(|row| all || !row.directory)
                        .map(|r| (r.path.clone(), r.directory))
                });
                if let Some((path, directory)) = first {
                    open_path(cx, &app, filter, local.panes, path, directory);
                }
            }),
        hstack((
            text(bind(move |rt| {
                if filter.with(rt, String::is_empty) {
                    return String::new();
                }
                local.rows.with(rt, |rows| {
                    let n = rows.iter().filter(|row| !row.directory).count();
                    if n == 1 {
                        "1 file".into()
                    } else {
                        format!("{n} files")
                    }
                })
            }))
            .text_size(sized(11.0))
            .text_color(tone(ui.scheme, |p| p.muted)),
            action("Clear filter", icons::X, move |cx| {
                filter.set(cx, String::new())
            }),
        ))
        .items_center()
        .hidden(bind(move |rt| filter.with(rt, String::is_empty))),
    ))
    .items_center()
    .gap(8.0)
    .pl(8.0)
    .h(28.0)
    .rounded(8.0)
    .bg(tone(ui.scheme, |p| p.own))
}

pub(super) fn browser(app: App, local: Local) -> impl View {
    let ui = app.ui;
    let Local {
        rows,
        panes,
        tree,
        filter,
        hide_dotfiles,
        ..
    } = local;
    let up = app.clone();
    let refresh = app.clone();
    let dots = app.clone();
    let list = variable_list(rows, row_key, ROW, {
        let app = app.clone();
        move |_, item| row(app.clone(), local, item)
    })
    .flex_1()
    .min_h(0.0);
    vstack((
        hstack((
            action("Up", icons::ARROW_UP, move |cx| {
                filter.set(cx, String::new());
                act(&up, cx, Files::up);
            }),
            text(bind(move |rt| {
                ui.chrome.with(rt, |c| format!("./{}", c.files.directory))
            }))
            .text_size(sized(12.0))
            .text_color(tone(ui.scheme, |p| p.muted))
            .truncate()
            .flex_1()
            .min_w(0.0),
            action("Refresh", icons::REFRESH_CW, move |cx| {
                act(&refresh, cx, Files::refresh)
            }),
            keyed(
                move |rt| hide_dotfiles.get(rt),
                move |_, hidden| {
                    let dots = dots.clone();
                    let (label, glyph) = if hidden {
                        ("Show Dotfiles", icons::EYE)
                    } else {
                        ("Hide Dotfiles", icons::EYE_OFF)
                    };
                    action(label, glyph, move |cx| {
                        hide_dotfiles.set(cx, !hidden);
                        act(&dots, cx, |f| f.set_hide_dotfiles(!hidden));
                    })
                },
            ),
        ))
        .items_center()
        .gap(4.0),
        filter_field(app, local),
        keyed(
            move |rt| {
                let unmatched = rows.with(rt, Vec::is_empty) && !ui.files.with(rt, Vec::is_empty);
                if unmatched && filter.with(rt, String::is_empty) {
                    "Only dotfiles here.".to_owned()
                } else if unmatched {
                    "No names match.".to_owned()
                } else {
                    ui.chrome.with(rt, |c| c.files.listing_note.clone())
                }
            },
            move |_, note| {
                if note.is_empty() {
                    return vstack(()).display_none().boxed();
                }
                vstack(
                    text(note)
                        .text_size(sized(13.0))
                        .text_color(tone(ui.scheme, |p| p.muted)),
                )
                .items_center()
                .pt(18.0)
                .px(8.0)
                .boxed()
            },
        ),
        list,
    ))
    .items_stretch()
    .gap(4.0)
    .px(8.0)
    .py(6.0)
    .rounded(10.0)
    .bg(tone(ui.scheme, |p| p.composer))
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
}

fn status(git: &str) -> &'static str {
    match git {
        "conflict" => "!",
        "untracked" => "U",
        "modified" => "M",
        "staged" => "S",
        "staged, modified" => "SM",
        _ => "",
    }
}

fn row(app: App, local: Local, item: Signal<FileRow>) -> impl View {
    let ui = app.ui;
    let toggle = app.clone();
    let chevron = keyed(
        move |rt| item.with(rt, |row| row.directory.then_some(row.expanded)),
        move |_, expanded| {
            let Some(expanded) = expanded else {
                return vstack(()).size(CHEVRON).boxed();
            };
            let glyph = if expanded {
                icons::CHEVRON_DOWN
            } else {
                icons::CHEVRON_RIGHT
            };
            let toggle = toggle.clone();
            hstack(icon_colored(glyph, 1.8, |t| t.text.icon_muted).size(12.0))
                .role(Role::Button)
                .focusable(true)
                .label(bind(move |rt| {
                    item.with(rt, |row| {
                        let verb = if expanded { "Collapse" } else { "Expand" };
                        format!("{verb} {}", row.path)
                    })
                }))
                .w(CHEVRON)
                .h(ROW)
                .items_center()
                .justify_center()
                .on_click(move |cx, _| {
                    let path = item.with_untracked(cx, |row| row.path.clone());
                    act(&toggle, cx, |files| files.toggle(&path));
                })
                .boxed()
        },
    )
    .w(CHEVRON)
    .shrink(0.0);
    let glyph = keyed(
        move |rt| {
            item.with(rt, |row| {
                if !row.directory {
                    icons::FILE_TEXT
                } else if row.expanded {
                    icons::FOLDER_OPEN
                } else {
                    icons::FOLDER
                }
            })
        },
        move |_, glyph| icon_colored(glyph, 1.6, |t| t.text.icon_muted).size(16.0),
    )
    .size(16.0)
    .shrink(0.0);
    let name = hstack((
        glyph,
        text(bind(move |rt| {
            item.with(rt, |r| {
                if r.note.is_empty() {
                    r.name.clone()
                } else {
                    format!("{} · {}", r.name, r.note)
                }
            })
        }))
        .text_size(sized(13.0))
        .truncate()
        .flex_1()
        .min_w(0.0),
        text(bind(move |rt| item.with(rt, |r| status(r.git).to_owned())))
            .text_size(sized(11.0))
            .font_semibold()
            .text_color(tone(ui.scheme, |p| p.muted))
            .shrink(0.0),
    ))
    .items_center()
    .gap(6.0)
    .flex_1()
    .min_w(0.0)
    .h(ROW)
    .role(Role::Button)
    .focusable(true)
    .label(bind(move |rt| item.with(rt, super::row_label)))
    .on_click(move |cx, _| {
        let (path, directory) = item.with_untracked(cx, |row| (row.path.clone(), row.directory));
        open_path(cx, &app, local.filter, local.panes, path, directory);
    });
    hstack((
        vstack(())
            .w(bind(move |rt| {
                item.with(rt, |row| row.depth as f32 * INDENT)
            }))
            .shrink(0.0),
        chevron,
        name,
    ))
    .h(ROW)
    .px(4.0)
    .rounded(6.0)
    .items_center()
    .bg(bind(move |rt| {
        if item.with(rt, |row| row.selected) {
            theme::palette(ui.scheme.get(rt)).raised
        } else {
            TRANSPARENT
        }
    }))
    .hover(|s| s.bg(Color::new(0.5, 0.5, 0.5, 0.1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_marks_leave_the_full_status_and_note_in_the_accessible_label() {
        let row = FileRow {
            name: "main.rs".into(),
            git: "staged, modified",
            note: "open".into(),
            ..FileRow::default()
        };
        assert_eq!(status(row.git), "SM");
        assert_eq!(
            super::super::row_label(&row),
            "main.rs · staged, modified · open"
        );
        assert_eq!(status(""), "");
    }
}
