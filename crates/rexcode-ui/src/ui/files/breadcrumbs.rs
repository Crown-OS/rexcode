//! The open file's path, with each folder leading back to the tree.
//!
//! Folders are keyed by their path, so those shared by the previous and the next
//! file keep their nodes, as does the file name.

use std::path::Path;

use crownui::prelude::*;

use super::panes::Panes;
use super::{Local, act};
use crate::ui::theme::tone;
use crate::ui::theme::typography::sized;
use crate::ui::{App, set};

/// The project (an empty path) or one of the folders above the open file.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Folder {
    path: String,
    name: String,
}

fn folders(project: String, file: &str) -> Vec<Folder> {
    let mut folders = vec![Folder {
        path: String::new(),
        name: project,
    }];
    let mut start = 0;
    for (end, _) in file.match_indices('/') {
        folders.push(Folder {
            path: file[..end].to_owned(),
            name: file[start..end].to_owned(),
        });
        start = end + 1;
    }
    folders
}

fn project_name(root: &Path) -> String {
    // A root such as "." has no name of its own.
    root.file_name().map(ToOwned::to_owned).map_or_else(
        || "project".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn folder_key(folder: &Folder) -> String {
    folder.path.clone()
}

/// Nothing while no file is open.
pub(super) fn view(app: App, local: Local) -> impl View {
    component(move |cx| trail(cx, app, local))
}

fn trail(cx: &mut Cx, app: App, local: Local) -> impl View + use<> {
    let ui = app.ui;
    let path = cx.memo(move |rt| {
        ui.chrome
            .with(rt, |c| c.files.path.clone().unwrap_or_default())
    });
    let items = cx.signal(Vec::new());
    let named = app.clone();
    cx.effect(move |rt| {
        let file = path.get(rt);
        if file.is_empty() {
            return;
        }
        let project = named.controller.try_borrow().ok().and_then(|controller| {
            controller
                .as_ref()
                .map(|controller| project_name(controller.files().root()))
        });
        let project = project.unwrap_or_else(|| "project".to_owned());
        set(rt, items, folders(project, &file));
    });

    let trail = for_each(items, folder_key, move |_, item| {
        folder(app.clone(), local, item)
    })
    .flex_row()
    .flex_wrap()
    .items_center()
    .min_w(0.0);
    let name = text(bind(move |rt| {
        path.with(rt, |path| {
            path.rsplit('/').next().unwrap_or_default().to_owned()
        })
    }))
    .text_size(sized(12.0))
    .font_semibold()
    .truncate()
    .min_w(0.0);
    let state = text(bind(move |rt| {
        ui.chrome.with(rt, |c| {
            if c.files.saving {
                "· Saving…".to_owned()
            } else if c.files.dirty {
                "· Unsaved changes".to_owned()
            } else {
                String::new()
            }
        })
    }))
    .text_size(sized(12.0))
    .shrink(0.0);

    hstack((trail, name, state))
        .flex_wrap()
        .items_center()
        .gap(4.0)
        .min_w(0.0)
        .label(bind(move |rt| path.get(rt)))
        .hidden(bind(move |rt| path.with(rt, String::is_empty)))
}

fn folder(app: App, local: Local, item: Signal<Folder>) -> impl View {
    let ui = app.ui;
    let Local {
        filter,
        panes,
        tree,
        ..
    } = local;
    let segment = button(bind(move |rt| item.with(rt, |f| f.name.clone())))
        .label(bind(move |rt| {
            item.with(rt, |f| format!("Show {} in the tree", f.name))
        }))
        .text_size(sized(12.0))
        .truncate()
        .max_w(160.0)
        .min_w(0.0)
        .px(4.0)
        .py(2.0)
        .bg(tone(ui.scheme, |p| p.window))
        .on_click(move |cx, _| {
            let folder = item.with_untracked(cx, |f| f.path.clone());
            filter.set(cx, String::new());
            if !tree.get(cx) {
                panes.update(cx, |p: &mut Panes| p.toggle(false));
            }
            // Only the tree moves: the open file and its edits stay.
            act(&app, cx, |files| {
                if files.directory() != folder {
                    files.enter(&folder);
                }
            });
        });
    hstack((
        segment,
        text("/")
            .text_size(sized(12.0))
            .text_color(tone(ui.scheme, |p| p.muted)),
    ))
    .items_center()
    .gap(2.0)
    .min_w(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(file: &str) -> Vec<(String, String)> {
        folders("zeron".into(), file)
            .into_iter()
            .map(|f| (f.path, f.name))
            .collect()
    }

    #[test]
    fn each_folder_is_identified_by_its_path() {
        let pair = |path: &str, name: &str| (path.to_owned(), name.to_owned());
        assert_eq!(paths("a.rs"), [pair("", "zeron")]);
        assert_eq!(
            paths("src/ds/src/a.rs"),
            [
                pair("", "zeron"),
                pair("src", "src"),
                pair("src/ds", "ds"),
                pair("src/ds/src", "src"),
            ]
        );
    }
}
