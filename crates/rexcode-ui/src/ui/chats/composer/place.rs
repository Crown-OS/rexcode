//! The local project Files is on, and what its Git `HEAD` names.
//!
//! It describes this desktop's folder only. Where the chat's provider runs
//! cannot be verified here, so nothing is said about it.
//!
//! Small files are read on a short-lived thread; no `git` process runs and
//! nothing is written. They are read again when the project changes or the
//! composer is rebuilt, never on a timer.

use crate::ui::shortcuts::place::{Head, repository};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use crownui::prelude::*;

use crate::model::Screen;
use crate::ui::theme::tone;
use crate::ui::theme::typography::sized;
use crate::ui::{App, set};

/// How often a running read is checked.
const POLL: Duration = Duration::from_millis(30);
/// How long the label waits for a slow filesystem.
const TIMEOUT: Duration = Duration::from_secs(2);
/// Reads that may be running at once, counting those given up on.
const MAX_READS: usize = 8;
#[derive(Clone, Debug, PartialEq, Eq)]
struct Project {
    /// The name in the project list, if the folder is listed.
    name: Option<String>,
    root: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Found {
    /// The resolved folder's name, for a project that is not listed.
    folder: Option<String>,
    git: (Head, bool),
}

pub(in crate::ui) fn view(app: App) -> impl View {
    let chrome = app.ui.chrome;
    let controller = app.controller.clone();
    keyed(
        move |rt| {
            // Switching projects shows in the chrome.
            chrome.with(rt, |_| ());
            let controller = controller.try_borrow().ok()?;
            let controller = controller.as_ref()?;
            let root = controller.files().root();

            Some(Project {
                name: controller
                    .projects()
                    .projects
                    .iter()
                    .find(|project| project.root == root)
                    .map(|project| project.name.clone()),
                root: root.to_owned(),
            })
        },
        move |cx, project| match project {
            Some(project) => row(cx, app.clone(), project).boxed(),
            None => vstack(()).display_none().boxed(),
        },
    )
    .flex_col()
    .items_stretch()
    .min_w(0.0)
}

fn row(cx: &mut Cx, app: App, project: Project) -> impl View + use<> {
    let ui = app.ui;
    let Project { name, root } = project;
    let found = cx.signal(None::<Found>);
    match start(root) {
        Some(receiver) => wait(cx, receiver, found, Instant::now() + TIMEOUT),
        None => found.set(cx, Some(unavailable())),
    }

    if ui.workspace {
        let hovered = cx.signal(false);
        let ink = move || {
            bind(move |rt| {
                let palette = crate::ui::theme::palette(ui.scheme.get(rt));
                if hovered.get(rt) {
                    palette.muted
                } else {
                    palette.tertiary
                }
            })
        };
        let separator = move || {
            icon(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="m9 5 6 7-6 7" fill="none" stroke="#000" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
                tone(ui.scheme, |p| Color { a: 0.28, ..p.text }),
            ).size(10.0).shrink(0.0)
        };
        let lead = keyed(
            move |rt| found.with(rt, |state| state.as_ref().is_some_and(|f| f.git.1)),
            move |_, linked| {
                let svg = if linked {
                    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.75"><circle cx="6" cy="6" r="2.25"/><circle cx="6" cy="18" r="2.25"/><circle cx="18" cy="18" r="2.25"/><path d="M6 8.25v7.5M6 9q0 3 3 3h6q3 0 3 3v.75"/></svg>"##
                } else {
                    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M3 7a3 3 0 0 1 3-3h3l3 3h6a3 3 0 0 1 3 3v7a3 3 0 0 1-3 3H6a3 3 0 0 1-3-3Z" fill="none" stroke="#000" stroke-width="1.75" stroke-linejoin="round"/></svg>"##
                };
                icon(svg, ink()).size(12.0)
            },
        ).size(12.0).shrink(0.0);
        let project = bind(move |rt| {
            found.with(rt, |state| {
                name.as_deref()
                    .or_else(|| state.as_ref()?.folder.as_deref())
                    .unwrap_or("this folder")
                    .to_owned()
            })
        });
        let branch = bind(move |rt| {
            found.with(rt, |state| match state.as_ref().map(|s| &s.git.0) {
                Some(Head::Branch(name) | Head::Detached(name)) => name.clone(),
                Some(Head::NoRepository) => "No ref".to_owned(),
                Some(Head::Unavailable) => "Unavailable".to_owned(),
                None => "…".to_owned(),
            })
        });
        return hstack((
            lead,
            hstack((text("Local").max_w(120.0).mb(2.0), separator()))
                .items_center()
                .gap(4.0)
                .shrink(0.0),
            text(project).truncate().min_w(0.0).max_w(140.0).mb(2.0),
            hstack((
                separator(),
                text(branch).truncate().min_w(0.0).max_w(180.0).mb(2.0),
            ))
            .items_center()
            .gap(4.0)
            .shrink(1000.0)
            .min_w(50.0)
            .overflow_hidden(),
        ))
        .items_center()
        .h(24.0)
        .px(6.0)
        .gap(6.0)
        .rounded(8.0)
        .min_w(0.0)
        .overflow_hidden()
        .text_size(sized(12.0))
        .font_medium()
        .text_color(ink())
        .cursor(CursorIcon::Pointer)
        .on_pointer_enter(move |cx, _| hovered.set(cx, true))
        .on_pointer_leave(move |cx, _| hovered.set(cx, false))
        .hover(|style| {
            style.bg(bind(move |rt| match ui.scheme.get(rt).scheme {
                ColorScheme::Dark => Color::new(1.0, 1.0, 1.0, 0.05),
                _ => Color::new(0.0, 0.0, 0.0, 0.04),
            }))
        })
        .active(|style| {
            style.bg(bind(move |rt| match ui.scheme.get(rt).scheme {
                ColorScheme::Dark => Color::new(1.0, 1.0, 1.0, 0.09),
                _ => Color::new(0.0, 0.0, 0.0, 0.07),
            }))
        })
        .role(Role::Button)
        .label("Open Files")
        .focusable(true)
        .on_click(move |cx, event| {
            event.stop_propagation();
            app.act(cx, |controller| controller.show(Screen::Files));
        })
        .boxed();
    }

    hstack((
        text(bind(move |rt| {
            found.with(rt, |found| {
                let folder = found.as_ref().and_then(|found| found.folder.as_deref());
                let name = name.as_deref().or(folder).unwrap_or("this folder");
                format!("Local project: {name}")
            })
        }))
        .text_size(sized(12.0))
        .truncate()
        .shrink(1.0)
        .min_w(0.0),
        // Shrinks far faster than the project, so it gives way first.
        text(bind(move |rt| {
            found.with(rt, |found| describe(found.as_ref().map(|f| &f.git)))
        }))
        .text_size(sized(12.0))
        .text_color(tone(ui.scheme, |p| p.muted))
        .truncate()
        .shrink(1000.0)
        .min_w(0.0),
        spacer(),
        button("Open Files")
            .text_size(sized(12.0))
            .bg(tone(ui.scheme, |p| p.raised))
            .shrink(0.0)
            .on_click(move |cx, event| {
                event.stop_propagation();
                app.act(cx, |controller| controller.show(Screen::Files));
            }),
    ))
    .items_center()
    .gap(8.0)
    .min_w(0.0)
    .overflow_hidden()
    .boxed()
}

fn describe(git: Option<&(Head, bool)>) -> String {
    let Some((head, linked)) = git else {
        return "Reading branch…".into();
    };
    let prefix = if *linked { "Worktree · " } else { "" };
    match head {
        Head::NoRepository => "No Git repository".into(),
        Head::Unavailable => "Git branch unavailable".into(),
        Head::Branch(name) => format!("{prefix}Branch: {name}"),
        Head::Detached(commit) => format!("{prefix}Detached at {commit}"),
    }
}

fn unavailable() -> Found {
    Found {
        folder: None,
        git: (Head::Unavailable, false),
    }
}

/// Reads on a new thread, unless too many are still running.
fn start(root: PathBuf) -> Option<Receiver<Found>> {
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    struct Permit;
    impl Drop for Permit {
        fn drop(&mut self) {
            ACTIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }
    ACTIVE
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < MAX_READS).then_some(n + 1)
        })
        .ok()?;
    let permit = Permit;
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("rexcode-place".into())
        .spawn(move || {
            let _permit = permit;
            // Nobody listens once the view is gone.
            let _ = sender.send(read(&root));
        })
        .ok()?;
    Some(receiver)
}

/// Checks for the answer until it arrives or `deadline` passes. The check is
/// dropped with the view, so an earlier project's answer is never shown.
fn wait(cx: &mut Cx, receiver: Receiver<Found>, found: Signal<Option<Found>>, deadline: Instant) {
    cx.spawn(
        async { tokio::time::sleep(POLL).await },
        move |cx, ()| match receiver.try_recv() {
            Ok(answer) => set(cx, found, Some(answer)),
            Err(TryRecvError::Empty) if Instant::now() < deadline => {
                wait(cx, receiver, found, deadline);
            }
            Err(_) => set(cx, found, Some(unavailable())),
        },
    );
}

fn read(root: &Path) -> Found {
    // A relative root, such as ".", has no name or parents until resolved.
    let Ok(root) = root.canonicalize() else {
        return unavailable();
    };
    Found {
        folder: root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
        git: repository(&root),
    }
}
