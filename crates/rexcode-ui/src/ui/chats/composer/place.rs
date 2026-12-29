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

/// Measure the whole footer, not the chip, so changing the trail cannot
/// feed back into its own breakpoint. Keep the same action and Git read
/// mounted across resizes. The leading icon and its padding take 24px.
pub(in crate::ui) fn footer<V: View + 'static>(
    app: App,
    min_trail_width: f32,
    content: impl FnOnce(AnyView) -> V + 'static,
) -> impl View {
    component(move |cx| {
        let compact = cx.signal(false);
        let chip = view(app)
            .max_w(bind(move |rt| if compact.get(rt) { 24.0 } else { 512.0 }))
            .min_w(24.0)
            .overflow_hidden();
        crate::ui::markdown::mounted(content(chip.boxed()), move |cx, node| {
            let rect = cx.observe_rect(node);
            cx.effect(move |rt| {
                let width = rect.get(rt).size.width;
                set(rt, compact, width > 0.0 && width < min_trail_width);
            });
        })
    })
}

pub(in crate::ui) fn view(app: App) -> Element<impl crownui::ext::Kind> {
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
        let project = cx.memo(move |rt| {
            found.with(rt, |state| {
                name.as_deref()
                    .or_else(|| state.as_ref()?.folder.as_deref())
                    .unwrap_or("this folder")
                    .to_owned()
            })
        });
        let branch = cx
            .memo(move |rt| found.with(rt, |state| branch_label(state.as_ref().map(|s| &s.git.0))));
        return hstack(trail(lead, separator, project, branch))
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

/// How a name in the workspace chip gives up room, in Zeron's widths.
#[derive(Clone, Copy)]
struct Fit {
    /// The least a truncated name keeps.
    floor: f32,
    /// The most any name takes.
    cap: f32,
    /// Names of at most this many characters are about as narrow as `floor`,
    /// so they stay whole rather than being padded out to it.
    whole: usize,
}

const PROJECT: Fit = Fit {
    floor: 44.0,
    cap: 140.0,
    whole: 5,
};
const BRANCH: Fit = Fit {
    floor: 36.0,
    cap: 180.0,
    whole: 4,
};
/// The chevron before the branch and the gap after it.
const CHEVRON: f32 = 14.0;

impl Fit {
    fn truncates(self, label: &str) -> bool {
        label.chars().nth(self.whole).is_some()
    }
}

fn name(label: Memo<String>, fit: Fit) -> impl View {
    text(label)
        .truncate()
        .min_w(bind(move |rt| {
            label.with(rt, |l| if fit.truncates(l) { fit.floor } else { 0.0 })
        }))
        .max_w(fit.cap)
        .shrink(bind(move |rt| {
            label.with(rt, |l| if fit.truncates(l) { 1.0 } else { 0.0 })
        }))
        .mb(2.0)
}

/// The workspace chip's contents. Short of room, the branch gives way first,
/// then the project.
fn trail<L: View, S: View>(
    lead: L,
    separator: impl Fn() -> S,
    project: Memo<String>,
    branch: Memo<String>,
) -> (L, impl View, impl View, impl View) {
    (
        lead,
        hstack((text("Local").max_w(120.0).mb(2.0), separator()))
            .items_center()
            .gap(4.0)
            .shrink(0.0),
        name(project, PROJECT),
        hstack((separator(), name(branch, BRANCH)))
            .items_center()
            .gap(4.0)
            // Far faster than the project, down to its floor.
            .shrink(bind(move |rt| {
                branch.with(rt, |l| if BRANCH.truncates(l) { 1000.0 } else { 0.0 })
            }))
            .min_w(bind(move |rt| {
                branch.with(rt, |l| {
                    if BRANCH.truncates(l) {
                        CHEVRON + BRANCH.floor
                    } else {
                        0.0
                    }
                })
            }))
            .overflow_hidden(),
    )
}

/// The workspace chip's name for `HEAD`; `None` while it is being read.
fn branch_label(head: Option<&Head>) -> String {
    match head {
        None => "Reading branch…".into(),
        Some(Head::Branch(name)) => name.clone(),
        // A bare commit would read as a branch of that name.
        Some(Head::Detached(commit)) => format!("Detached at {commit}"),
        Some(Head::NoRepository) => "No ref".into(),
        Some(Head::Unavailable) => "Branch unavailable".into(),
    }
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ::graphics::RecordingTextSystem;
    use ::semantics::Role;
    use ::taffy_layout::TaffyEngine;
    use ::view::{LayoutState, TextCache, Ui};
    use anyhow::Context;

    use super::*;

    const LONG_PROJECT: &str = "Atlas Platform Monorepo";
    const LONG_BRANCH: &str = "zeron/create-readme-update-for-onboarding";

    /// The laid-out widths of the project and branch names in a chip `width` wide.
    fn widths(project: &str, branch: &str, width: f32) -> anyhow::Result<(f32, f32)> {
        let labels = [project.to_owned(), branch.to_owned()];
        let [first, second] = labels.clone();
        let mut ui = Ui::new(component(move |cx| {
            let project = cx.memo(move |_| first.clone());
            let branch = cx.memo(move |_| second.clone());
            let chevron = || vstack(()).size(10.0).shrink(0.0);
            let lead = vstack(()).size(12.0).shrink(0.0);
            vstack((hstack(trail(lead, chevron, project, branch))
                .items_center()
                .px(6.0)
                .gap(6.0)
                .min_w(0.0)
                .overflow_hidden()
                .text_size(12.0),))
            .items_stretch()
            .w(width)
        }));
        let mut layout = LayoutState::new(TaffyEngine::new());
        let mut text = TextCache::new(RecordingTextSystem);
        ui.set_viewport(Size::new(900.0, 100.0));
        for _ in 0..3 {
            ui.update(Duration::from_millis(16));
            ui.layout(&mut layout, &mut text);
            let _ = ui.take_frame();
            text.finish_frame();
        }
        let tree = ui.semantic_tree();
        let mut found = [None; 2];
        let mut stack: Vec<_> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            let node = tree.get(id).context("missing node")?;
            for (label, found) in labels.iter().zip(&mut found) {
                if node.role == Role::Text && node.name.as_deref() == Some(label.as_str()) {
                    *found = Some(node.bounds.size.width);
                }
            }
            stack.extend(node.children.iter().copied());
        }
        Ok((
            found[0].context("no project")?,
            found[1].context("no branch")?,
        ))
    }

    fn near(actual: f32, expected: f32) -> bool {
        (actual - expected).abs() <= 1.0
    }

    #[test]
    fn the_branch_gives_way_before_the_project() -> anyhow::Result<()> {
        let (project, branch) = widths(LONG_PROJECT, LONG_BRANCH, 640.0)?;
        assert!(near(project, PROJECT.cap), "{project}");
        assert!(near(branch, BRANCH.cap), "{branch}");

        let (project, branch) = widths(LONG_PROJECT, LONG_BRANCH, 340.0)?;
        assert!(near(project, PROJECT.cap), "{project}");
        assert!(branch < BRANCH.cap && branch > BRANCH.floor, "{branch}");

        let (project, branch) = widths(LONG_PROJECT, LONG_BRANCH, 250.0)?;
        assert!(near(branch, BRANCH.floor), "{branch}");
        assert!(
            project < PROJECT.cap && project > PROJECT.floor,
            "{project}"
        );

        let (project, branch) = widths(LONG_PROJECT, LONG_BRANCH, 140.0)?;
        assert!(near(project, PROJECT.floor), "{project}");
        assert!(near(branch, BRANCH.floor), "{branch}");
        Ok(())
    }

    #[test]
    fn short_names_are_neither_cut_nor_padded() -> anyhow::Result<()> {
        let (project, branch) = widths("zeron", "main", 640.0)?;
        assert!(project < PROJECT.floor, "{project}");
        assert!(branch < BRANCH.floor, "{branch}");

        // A short branch stays whole, so the long project gives way.
        let (project, short) = widths(LONG_PROJECT, "main", 250.0)?;
        assert!(near(short, branch), "{short}");
        assert!(
            project < PROJECT.cap && project > PROJECT.floor,
            "{project}"
        );
        Ok(())
    }

    #[test]
    fn every_head_state_has_its_own_label() {
        let label = |head| branch_label(Some(&head));
        assert_eq!(branch_label(None), "Reading branch…");
        assert_eq!(label(Head::Branch("main".into())), "main");
        assert_eq!(
            label(Head::Detached("1a2b3c4".into())),
            "Detached at 1a2b3c4"
        );
        assert_eq!(label(Head::NoRepository), "No ref");
        assert_eq!(label(Head::Unavailable), "Branch unavailable");
    }
}
