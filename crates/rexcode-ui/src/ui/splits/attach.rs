//! Project files and chats attached to a side pane's draft.
//!
//! A file is the same Markdown link the main composer writes, so its chips,
//! removal and sending work alike, and each draft keeps its own. Files are
//! picked a folder at a time, or as open in Files; only names are listed, never
//! contents. A chat is named after the message, as the main composer does.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use crownui::ext::{Key, NamedKey};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;
use rexcode_workspace::{EntryKind, Workspace};

use super::super::chats::chips;
use super::super::theme::tone;
use super::super::theme::typography::sized;
use super::Slot;
use crate::model::Reference;
use crate::ui::App;

/// Rows listed at once. The filter reaches the others.
const SHOWN: usize = 8;
/// How often a running listing is checked on.
const POLL: Duration = Duration::from_millis(30);

/// The attaching state of one pane's composer.
#[derive(Clone, Copy)]
pub(super) struct Attach {
    open: Signal<bool>,
    /// Changes to build the text area again, which puts its caret at the end.
    pub(super) generation: Signal<u64>,
}

impl Attach {
    pub(super) fn new(cx: &mut Cx) -> Self {
        Self {
            open: cx.signal(false),
            generation: cx.signal(0),
        }
    }
}

/// Writes a changed draft and hands the keyboard back to the end of it.
fn rewrite(
    cx: &mut Cx,
    app: &App,
    id: ConversationId,
    slot: Slot,
    attach: Attach,
    change: impl FnOnce(&str) -> Option<String>,
) -> bool {
    if slot.chrome.with_untracked(cx, |c| c.sending) {
        return false;
    }
    let Some(next) = slot.draft.with_untracked(cx, |draft| change(draft)) else {
        return false;
    };
    app.act(cx, |controller| controller.set_draft_for(id, next));
    attach.generation.update(cx, |g| *g = g.wrapping_add(1));
    true
}

/// The chips of the chats attached to the pane's draft.
fn chat_chips(
    app: &App,
    id: ConversationId,
    slot: Slot,
    title: &str,
    references: Vec<Reference>,
) -> AnyView {
    if references.is_empty() {
        return vstack(()).display_none().boxed();
    }
    let scheme = app.ui.scheme;
    let chrome = slot.chrome;
    let chips: Vec<_> = references
        .into_iter()
        .map(|reference| {
            let open = app.clone();
            let remove = app.clone();
            let chat = reference.id;
            hstack((
                button(reference.title.clone())
                    .label(format!("Open attached chat {} in {title}", reference.title))
                    .text_size(sized(12.0))
                    .bg(tone(scheme, |p| p.raised))
                    .on_click(move |cx, _| open.act(cx, |controller| controller.open(chat))),
                button("×")
                    .label(format!(
                        "Remove attached chat {} in {title}",
                        reference.title
                    ))
                    .text_size(sized(12.0))
                    .bg(tone(scheme, |p| p.raised))
                    .disabled(bind(move |rt| chrome.with(rt, |c| c.sending)))
                    .when_disabled(|style| style.opacity(0.45))
                    .on_click(move |cx, _| {
                        remove.act(cx, |controller| controller.detach(id, chat));
                    }),
            ))
            .gap(2.0)
        })
        .collect();
    hstack(chips).flex_row().flex_wrap().gap(6.0).boxed()
}

/// The chips of the pane's draft.
pub(super) fn chip_row(
    app: App,
    id: ConversationId,
    slot: Slot,
    attach: Attach,
) -> impl View + use<> {
    let chrome = slot.chrome;
    keyed(
        move |rt| {
            let paths = slot.draft.with(rt, |draft| chips::attached(draft));
            let title = chrome.with(rt, |c| c.title.clone());
            (paths, title, slot.attached.with(rt, Vec::clone))
        },
        move |_, (paths, title, references)| {
            let edit = app.clone();
            let files = chips::row(
                &app,
                paths,
                &format!(" in {title}"),
                move |rt| chrome.with(rt, |c| c.sending),
                move |cx, path| {
                    rewrite(cx, &edit, id, slot, attach, |draft| {
                        Some(chips::without(draft, path))
                    });
                },
            );
            vstack((files, chat_chips(&app, id, slot, &title, references)))
                .items_stretch()
                .gap(4.0)
        },
    )
    .flex_col()
    .items_stretch()
    .shrink(0.0)
}

/// Opens and closes the pane's file list.
pub(super) fn button_for(app: &App, slot: Slot, attach: Attach) -> impl View + use<> {
    let chrome = slot.chrome;
    button("Attach file")
        .label(super::named(chrome, |title| {
            format!("Attach file to {title}")
        }))
        .bg(tone(app.ui.scheme, |p| p.raised))
        .disabled(bind(move |rt| chrome.with(rt, |c| c.sending)))
        .when_disabled(|style| style.opacity(0.45))
        .on_click(move |cx, _| attach.open.update(cx, |open| *open = !*open))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    path: String,
    folder: bool,
}

#[derive(Debug, Default)]
struct Folder {
    /// Folders first, each group by path.
    items: Vec<Item>,
    /// Set when a bound or an error left something out.
    partial: bool,
}

/// Lists one folder, leaving out what the main composer's file list does.
fn list(root: PathBuf, directory: &str, hide_dotfiles: bool) -> Folder {
    let Ok(listing) = Workspace::open(&root).and_then(|w| w.list(directory)) else {
        return Folder {
            items: Vec::new(),
            partial: true,
        };
    };
    let mut items: Vec<Item> = listing
        .entries
        .into_iter()
        .filter_map(|entry| {
            let name = entry.path.rsplit('/').next().unwrap_or_default();
            if name.chars().any(char::is_control) || (hide_dotfiles && name.starts_with('.')) {
                return None;
            }
            let folder = match entry.kind {
                EntryKind::File => false,
                EntryKind::Directory if !matches!(name, "target" | "node_modules") => true,
                _ => return None,
            };
            Some(Item {
                path: entry.path,
                folder,
            })
        })
        .collect();
    items.sort_by_key(|item| !item.folder);
    Folder {
        items,
        partial: listing.truncated || listing.skipped > 0,
    }
}

/// The first items whose name holds `query`, and whether more do.
fn matching(items: &[Item], query: &str) -> (Vec<Item>, bool) {
    let query = query.to_lowercase();
    let mut found = items.iter().filter(|item| {
        let name = item.path.rsplit('/').next().unwrap_or_default();
        name.to_lowercase().contains(&query)
    });
    let shown = found.by_ref().take(SHOWN).cloned().collect();
    (shown, found.next().is_some())
}

fn wait(cx: &mut Cx, running: Rc<RefCell<Receiver<Folder>>>, found: Signal<Option<Rc<Folder>>>) {
    cx.spawn(async { tokio::time::sleep(POLL).await }, move |cx, ()| {
        let received = running.borrow().try_recv();
        let folder = match received {
            Ok(folder) => folder,
            Err(TryRecvError::Empty) => return wait(cx, running, found),
            Err(TryRecvError::Disconnected) => Folder {
                items: Vec::new(),
                partial: true,
            },
        };
        found.set(cx, Some(Rc::new(folder)));
    });
}

/// What needs no browsing: the file open in Files, and the other chats shown.
fn offers(
    app: App,
    id: ConversationId,
    slot: Slot,
    attach: Attach,
    title: String,
    refused: Signal<bool>,
) -> impl View + use<> {
    let ui = app.ui;
    let source = app.clone();
    keyed(
        move |rt| {
            let (path, selected) = ui
                .chrome
                .with(rt, |c| (chips::open_file(&c.files), c.selected));
            let mut shown: Vec<_> = ui
                .panes
                .open
                .with(rt, |open| open.iter().map(|pane| pane.id).collect());
            shown.extend(selected);
            // What can be attached changes with these.
            slot.attached.with(rt, |_| ());
            ui.chats.with(rt, |_| ());
            let mut chats = source
                .controller
                .try_borrow()
                .ok()
                .and_then(|c| Some(c.as_ref()?.attachable(id)))
                .unwrap_or_default();
            chats.retain(|chat| shown.contains(&chat.id));
            (path, chats)
        },
        move |_, (path, chats): (Option<String>, Vec<Reference>)| {
            let file = path.map(|path| {
                let app = app.clone();
                button(format!("Open file: {path}"))
                    .label(format!("Attach open file {path} to {title}"))
                    .justify_start()
                    .text_size(sized(12.0))
                    .bg(tone(ui.scheme, |p| p.surface))
                    .on_click(move |cx, _| {
                        if chips::still_open(&app, &path)
                            && rewrite(cx, &app, id, slot, attach, |draft| {
                                chips::with_file(draft, &path)
                            })
                        {
                            attach.open.set(cx, false);
                        } else {
                            refused.set(cx, true);
                        }
                    })
            });
            let chats: Vec<_> = chats
                .into_iter()
                .map(|chat| {
                    let app = app.clone();
                    button(format!("Chat: {}", chat.title))
                        .label(format!("Attach chat {} to {title}", chat.title))
                        .justify_start()
                        .text_size(sized(12.0))
                        .bg(tone(ui.scheme, |p| p.surface))
                        .disabled(bind(move |rt| slot.chrome.with(rt, |c| c.sending)))
                        .when_disabled(|style| style.opacity(0.45))
                        .on_click(move |cx, _| {
                            app.act(cx, |controller| controller.attach(id, chat.id));
                            attach.open.set(cx, false);
                            attach.generation.update(cx, |g| *g = g.wrapping_add(1));
                        })
                })
                .collect();
            vstack((file, vstack(chats).items_stretch().gap(2.0)))
                .items_stretch()
                .gap(2.0)
        },
    )
    .flex_col()
    .items_stretch()
}

/// The file list, while open. Each folder is read off the UI thread.
pub(super) fn picker(
    app: App,
    id: ConversationId,
    slot: Slot,
    attach: Attach,
) -> impl View + use<> {
    keyed(
        move |rt| attach.open.get(rt),
        move |cx, open| {
            if !open {
                return vstack(()).display_none().boxed();
            }
            panel(cx, app.clone(), id, slot, attach).boxed()
        },
    )
    .flex_col()
    .items_stretch()
    .shrink(0.0)
}

fn panel(
    cx: &mut Cx,
    app: App,
    id: ConversationId,
    slot: Slot,
    attach: Attach,
) -> impl View + use<> {
    let scheme = app.ui.scheme;
    let title = slot.chrome.with_untracked(cx, |c| c.title.clone());
    let directory = cx.signal(String::new());
    let query = cx.signal(String::new());
    let refused = cx.signal(false);

    let header = hstack((
        text(bind(move |rt| {
            directory.with(rt, |d| {
                if d.is_empty() {
                    "Project files".to_owned()
                } else {
                    format!("Project files in {d}")
                }
            })
        }))
        .text_size(sized(11.0))
        .text_color(tone(scheme, |p| p.muted))
        .truncate()
        .flex_1()
        .min_w(0.0),
        button("Up")
            .label(format!("Up a folder for {title}"))
            .text_size(sized(12.0))
            .disabled(bind(move |rt| directory.with(rt, String::is_empty)))
            .when_disabled(|style| style.opacity(0.45))
            .on_click(move |cx, _| {
                let parent = directory.with_untracked(cx, |d| {
                    d.rsplit_once('/')
                        .map_or("", |(parent, _)| parent)
                        .to_owned()
                });
                query.set(cx, String::new());
                directory.set(cx, parent);
            }),
        button("Close")
            .label(format!("Close file list for {title}"))
            .text_size(sized(12.0))
            .on_click(move |cx, _| attach.open.set(cx, false)),
    ))
    .items_center()
    .gap(4.0);

    let offered = offers(app.clone(), id, slot, attach, title.clone(), refused);

    let rows = keyed(move |rt| directory.get(rt), {
        let title = title.clone();
        move |cx, shown: String| {
            let found = cx.signal(None::<Rc<Folder>>);
            let project = app.controller.try_borrow().ok().and_then(|controller| {
                let files = controller.as_ref()?.files();
                Some((files.root().to_owned(), files.hide_dotfiles()))
            });
            if let Some((root, hide)) = project {
                let (sender, receiver) = mpsc::channel();
                // Dropping the sender on failure ends the wait.
                let _ = std::thread::Builder::new()
                    .name("pane-files".into())
                    .spawn(move || {
                        let _ = sender.send(list(root, &shown, hide));
                    });
                wait(cx, Rc::new(RefCell::new(receiver)), found);
            }
            let app = app.clone();
            let title = title.clone();
            keyed(
                move |rt| {
                    let folder = found.with(rt, Option::clone);
                    query.with(rt, |query| {
                        folder.map(|f| {
                            let (items, more) = matching(&f.items, query);
                            (items, more, f.partial)
                        })
                    })
                },
                move |_, state| {
                    let note = |words: &'static str| {
                        text(words)
                            .text_size(sized(11.0))
                            .text_color(tone(scheme, |p| p.muted))
                    };
                    let Some((items, more, partial)) = state else {
                        return note("Listing project files…").boxed();
                    };
                    let status = if more {
                        Some("Type to find more")
                    } else if partial {
                        Some("Only part of this folder is listed")
                    } else if items.is_empty() {
                        Some("No matching files")
                    } else {
                        None
                    };
                    let buttons: Vec<_> = items
                        .into_iter()
                        .map(|Item { path, folder }| {
                            let app = app.clone();
                            let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
                            let (shown, label) = if folder {
                                (
                                    format!("{name}/"),
                                    format!("Open folder {path} for {title}"),
                                )
                            } else {
                                (name, format!("Attach {path} to {title}"))
                            };
                            button(shown)
                                .label(label)
                                .justify_start()
                                .text_size(sized(12.0))
                                .bg(tone(scheme, |p| p.surface))
                                .on_click(move |cx, _| {
                                    if folder {
                                        query.set(cx, String::new());
                                        directory.set(cx, path.clone());
                                    } else if rewrite(cx, &app, id, slot, attach, |draft| {
                                        chips::with_file(draft, &path)
                                    }) {
                                        attach.open.set(cx, false);
                                    } else {
                                        refused.set(cx, true);
                                    }
                                })
                        })
                        .collect();
                    vstack((vstack(buttons).items_stretch().gap(2.0), status.map(note)))
                        .items_stretch()
                        .boxed()
                },
            )
            .flex_col()
            .items_stretch()
        }
    })
    .flex_col()
    .items_stretch();

    let warning = keyed(
        move |rt| refused.get(rt),
        move |_, refused| {
            if !refused {
                return vstack(()).display_none().boxed();
            }
            text("Can't attach here: close any code block, or remove a chip.")
                .text_size(sized(11.0))
                .bg(tone(scheme, |p| p.warning))
                .text_color(tone(scheme, |p| p.on_warning))
                .boxed()
        },
    );

    vstack((
        offered,
        header,
        text_field(query, "Find a file")
            .label(format!("Find a file for {title}"))
            .w_full(),
        rows,
        warning,
    ))
    .role(Role::Group)
    .label(format!("Files for {title}"))
    .items_stretch()
    .gap(4.0)
    .p(6.0)
    .rounded(8.0)
    .border(1.0)
    .border_color(tone(scheme, |p| p.border))
    .on_key_down(move |cx, event| {
        if event.key == Key::Named(NamedKey::Escape) {
            event.prevent_default();
            event.stop_propagation();
            attach.open.set(cx, false);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chips::with_file;

    #[test]
    fn attached_links_are_chips_and_leave_the_text_as_written() {
        let path = "src/a b/[x]_é.rs";
        let next = with_file("look", path);
        assert_eq!(
            next.as_deref(),
            Some("look [@\\[x\\]\\_é.rs](src/a%20b/%5Bx%5D_é.rs) ")
        );
        let next = next.unwrap_or_default();
        assert_eq!(chips::attached(&next), [path]);
        assert_eq!(with_file(&next, path).as_deref(), Some(next.as_str()));
        assert_eq!(chips::without(&next, path), "look ");
    }

    #[test]
    fn nothing_is_attached_inside_code() {
        assert_eq!(with_file("```\ncode", "a"), None);
        assert_eq!(with_file("```", "a"), None);
        assert_eq!(
            with_file("```\ncode\n```", "a").as_deref(),
            Some("```\ncode\n```\n[@a](a) ")
        );
    }

    #[test]
    fn a_folder_lists_folders_first_and_filters_by_name() -> std::io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        for folder in ["src", "target"] {
            std::fs::create_dir(root.join(folder))?;
        }
        for file in [".env", "Cargo.toml", "src/lib.rs"] {
            std::fs::write(root.join(file), "")?;
        }
        let names = |items: &[Item]| items.iter().map(|i| i.path.clone()).collect::<Vec<_>>();
        let top = list(root.to_owned(), "", true);
        assert_eq!(names(&top.items), ["src", "Cargo.toml"]);
        assert_eq!(names(&matching(&top.items, "CARGO").0), ["Cargo.toml"]);
        let inner = list(root.to_owned(), "src", true);
        assert_eq!(names(&inner.items), ["src/lib.rs"]);
        Ok(())
    }
}
