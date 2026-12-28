//! A live, read-only list of the repository's local and remote tracking
//! branches. Nothing is fetched, checked out or created from here.
//!
//! While shown, the refs are read again a moment after each read finishes, so
//! reads never overlap. Hiding the view disposes its scope and ends that.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crownui::prelude::*;
use rexcode_git::{Branch, Repository};

use super::super::super::theme::typography::{code_font, sized};
use super::super::super::theme::{self, tone};
use super::super::super::{App, set};
use super::{background, stopped};

const REFRESH: Duration = Duration::from_secs(2);
const MAX_BRANCHES: usize = 1_000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    /// Full ref name, which identifies the branch.
    reference: String,
    label: Arc<str>,
    detail: Arc<str>,
    commit: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Listing {
    rows: Vec<Row>,
    note: String,
}

#[derive(Clone, Copy)]
struct State {
    rows: Signal<Vec<Row>>,
    note: Signal<String>,
    /// Full ref name of the branch whose details are shown.
    chosen: Signal<Option<String>>,
}

pub(super) fn view(app: App, root: PathBuf) -> impl View {
    let ui = app.ui;
    component(move |cx| {
        let state = State {
            rows: cx.signal(Vec::new()),
            note: cx.signal("Loading branches…".to_owned()),
            chosen: cx.signal(None),
        };
        watch(cx, root.clone(), state);
        let rows = variable_list(state.rows, row_key, 32.0, move |_, row| {
            branch_row(ui.scheme, state, row)
        })
        .flex_1()
        .min_h(0.0);
        let preview = keyed(
            move |rt| {
                let chosen = state.chosen.get(rt);
                state.rows.with(rt, |rows| {
                    rows.iter()
                        .find(|r| Some(&r.reference) == chosen.as_ref())
                        .map(|r| (r.reference.clone(), r.commit.clone()))
                })
            },
            move |cx, key| {
                let Some((_, commit)) = key else {
                    return vstack(()).display_none().boxed();
                };
                let refresh = cx.signal(0u64);
                let target = root.clone();
                let panel = keyed(
                    move |rt| refresh.get(rt),
                    move |cx, _| {
                        let root = target.clone();
                        let commit = commit.clone();
                        let lines = cx.signal(Vec::new());
                        let note = cx.signal("Comparing tracked files…".to_owned());
                        background(
                            cx,
                            move || compare(&root, &commit),
                            move |cx, result| match stopped(result) {
                                Ok((patch, message)) => {
                                    lines.set(cx, patch);
                                    note.set(cx, message);
                                }
                                Err(error) => note.set(cx, error),
                            },
                        );
                        vstack((
                            text(bind(move |rt| note.get(rt))).text_size(sized(12.0)),
                            variable_list(lines, super::line_index, 20.0, move |_, line| {
                                super::line_row(ui.scheme, line)
                            })
                            .flex_1()
                            .min_h(0.0),
                        ))
                        .items_stretch()
                        .flex_1()
                        .min_h(0.0)
                    },
                )
                .flex_1()
                .min_h(0.0);
                vstack((
                    button("Refresh comparison")
                        .self_start()
                        .on_click(move |cx, _| refresh.update(cx, |n| *n = n.wrapping_add(1))),
                    panel,
                ))
                .items_stretch()
                .flex_1()
                .min_h(0.0)
                .boxed()
            },
        )
        .flex_1()
        .min_h(0.0);
        vstack((
            text(bind(move |rt| state.note.get(rt)))
                .text_size(sized(12.0))
                .text_color(tone(ui.scheme, |p| p.muted)),
            rows,
            text(bind(move |rt| {
                let chosen = state.chosen.get(rt);
                state.rows.with(rt, |rows| {
                    rows.iter()
                        .find(|row| Some(&row.reference) == chosen.as_ref())
                        .map_or_else(String::new, |row| row.detail.to_string())
                })
            }))
            .modifier(code_font())
            .text_size(sized(12.0)),
            preview,
        ))
        .items_stretch()
        .gap(6.0)
        .flex_1()
        .min_w(0.0)
        .min_h(0.0)
        .overflow_hidden()
    })
}

fn compare(root: &Path, commit: &str) -> Result<(Vec<super::Line>, String), String> {
    let repo = Repository::open(root).map_err(|e| e.to_string())?;
    let path = root.canonicalize().map_err(|e| e.to_string())?;
    let top = repo.root().canonicalize().map_err(|e| e.to_string())?;
    let dir = path.strip_prefix(top).map_err(|e| e.to_string())?;
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let bytes = repo
        .compare_project(commit, dir, super::MAX_PATCH_BYTES + 1)
        .map_err(|e| e.to_string())?;
    let (lines, cut) = super::parse(&bytes);
    let message = if cut {
        "Tracked changes truncated."
    } else if lines.is_empty() {
        "No tracked changes."
    } else {
        "Tracked changes against working tree"
    };
    Ok((lines, message.to_owned()))
}

fn watch(cx: &mut Cx, root: PathBuf, state: State) {
    let target = root.clone();
    background(
        cx,
        move || load(&target),
        move |cx, result| {
            // A failed read keeps the last list and says why it may be old.
            match stopped(result) {
                Ok(listing) => {
                    // Unchanged refs leave the list and its scrolling alone.
                    if state.rows.with_untracked(cx, |r| *r != listing.rows) {
                        state.rows.set(cx, listing.rows);
                    }
                    note(cx, state, listing.note);
                }
                Err(error) => note(cx, state, error),
            }
            cx.spawn(
                async { tokio::time::sleep(REFRESH).await },
                move |cx, ()| watch(cx, root, state),
            );
        },
    );
}

fn note(cx: &mut Cx, state: State, note: String) {
    if state.note.with_untracked(cx, |n| *n != note) {
        set(cx, state.note, note);
    }
}

fn load(root: &Path) -> Result<Listing, String> {
    let repository = Repository::open(root).map_err(|error| error.to_string())?;
    let branches = repository.branches().map_err(|error| error.to_string())?;
    Ok(listing(branches))
}

/// The checked out branch first, then other local ones, then remote ones.
fn listing(mut branches: Vec<Branch>) -> Listing {
    // `origin/HEAD` only names another listed branch.
    branches
        .retain(|b| !(b.reference.starts_with("refs/remotes/") && b.reference.ends_with("/HEAD")));
    // Stable, so Git's name order remains within each group.
    branches.sort_by_key(|b| (!b.reference.starts_with("refs/heads/"), !b.current));
    let note = if branches.is_empty() {
        "No branches yet.".to_owned()
    } else if branches.len() > MAX_BRANCHES {
        format!("Only the first {MAX_BRANCHES} branches are shown.")
    } else {
        String::new()
    };
    branches.truncate(MAX_BRANCHES);
    Listing {
        rows: branches.into_iter().map(row).collect(),
        note,
    }
}

fn row(branch: Branch) -> Row {
    let full = branch.reference.as_str();
    let (name, kind) = match full.strip_prefix("refs/heads/") {
        Some(name) => (name, "local"),
        None => (full.strip_prefix("refs/remotes/").unwrap_or(full), "remote"),
    };
    let current = if branch.current { " · current" } else { "" };
    let label = format!("{name} · {kind}{current}");
    let mut detail = format!("{name}\nCommit {}", branch.commit);
    if let Some(upstream) = &branch.upstream {
        let upstream = upstream
            .strip_prefix("refs/remotes/")
            .or_else(|| upstream.strip_prefix("refs/heads/"))
            .unwrap_or(upstream);
        detail.push_str(&format!("\nUpstream {upstream}"));
    }
    if let Some(worktree) = &branch.worktree {
        detail.push_str(&format!("\nChecked out in {worktree}"));
    }
    Row {
        label: label.into(),
        detail: detail.into(),
        reference: branch.reference,
        commit: branch.commit,
    }
}

fn row_key(row: &Row) -> String {
    row.reference.clone()
}

fn branch_row(scheme: Signal<crate::ui::theme::Look>, state: State, row: Signal<Row>) -> impl View {
    vstack(
        button(bind(move |rt| row.with(rt, |r| r.label.to_string())))
            .justify_start()
            .bg(bind(move |rt| {
                let palette = theme::palette(scheme.get(rt));
                let chosen = state.chosen.get(rt);
                let open = row.with(rt, |r| chosen.as_ref() == Some(&r.reference));
                if open { palette.raised } else { palette.window }
            }))
            .on_click(move |cx, _| {
                let reference = row.with_untracked(cx, row_key);
                state.chosen.set(cx, Some(reference));
            }),
    )
    .items_stretch()
    .pb(2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branch(reference: &str, current: bool) -> Branch {
        Branch {
            reference: reference.into(),
            commit: "abc123".into(),
            current,
            upstream: None,
            worktree: None,
        }
    }

    #[test]
    fn orders_current_then_local_then_remote_without_remote_heads() {
        let found = listing(vec![
            branch("refs/heads/a", false),
            branch("refs/heads/main", true),
            branch("refs/remotes/origin/HEAD", false),
            branch("refs/remotes/origin/main", false),
            branch("refs/heads/z/HEAD", false),
        ]);
        let labels: Vec<_> = found.rows.iter().map(|r| &*r.label).collect();
        assert_eq!(
            labels,
            [
                "main · local · current",
                "a · local",
                "z/HEAD · local",
                "origin/main · remote",
            ]
        );
        assert!(found.note.is_empty());
    }

    #[test]
    fn describes_upstream_and_worktree() {
        let mut tracked = branch("refs/heads/topic", false);
        tracked.upstream = Some("refs/remotes/origin/topic".into());
        tracked.worktree = Some("/work/topic".into());
        assert_eq!(
            &*row(tracked).detail,
            "topic\nCommit abc123\nUpstream origin/topic\nChecked out in /work/topic"
        );
    }

    #[test]
    fn notes_empty_and_bounded_lists() {
        assert_eq!(listing(Vec::new()).note, "No branches yet.");
        let many = (0..=MAX_BRANCHES)
            .map(|n| branch(&format!("refs/heads/{n}"), false))
            .collect();
        let found = listing(many);
        assert_eq!(found.rows.len(), MAX_BRANCHES);
        assert!(found.note.starts_with("Only the first"));
    }
}
