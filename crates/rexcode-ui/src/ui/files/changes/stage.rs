//! Staging or unstaging the open change, one file at a time.
//!
//! The first press only reviews the file and asks. Confirming reviews it again
//! and touches the index only if nothing it showed has changed since.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crownui::prelude::*;
use rexcode_git::{Change, Entry, EntryKind, Revision};

use super::super::super::set;
use super::super::super::theme::typography::sized;
use super::super::super::theme::{Look, tone};
use super::{
    Item, Local, MAX_PATCH_BYTES, STAGED, background, items, project, request, section, stopped,
};

/// A reviewed action awaiting confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Pending {
    item: Item,
    /// Relative to the repository. Both names for a rename.
    paths: Vec<PathBuf>,
    revision: Revision,
    /// The start of the diff, whose header hashes the whole file. The revision
    /// does not cover files that are not staged.
    patch: Arc<[u8]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Job {
    Review(Item),
    Apply(Pending),
}

#[derive(Clone, Copy)]
pub(super) struct State {
    /// The latest job, and a count so that it can be run again.
    job: Signal<(u64, Option<Job>)>,
    busy: Signal<bool>,
    pub(super) pending: Signal<Option<Pending>>,
    note: Signal<String>,
}

impl State {
    pub(super) fn new(cx: &mut Cx) -> Self {
        Self {
            job: cx.signal((0, None)),
            busy: cx.signal(false),
            pending: cx.signal(None),
            note: cx.signal(String::new()),
        }
    }
}

fn unstages(item: &Item) -> bool {
    item.section == STAGED
}

fn verb(item: &Item) -> &'static str {
    if unstages(item) { "Unstage" } else { "Stage" }
}

/// The paths that the action on `item` names, refusing any that would reach
/// other changes too.
fn affected(entries: &[Entry], item: &Item) -> Result<Vec<PathBuf>, String> {
    let entry = entries.iter().find(|entry| entry.path == item.path);
    if entry.is_some_and(|entry| entry.kind == EntryKind::Conflicted) {
        return Err("Resolve this conflict with Git first.".into());
    }
    if item.path.as_os_str().as_encoded_bytes().ends_with(b"/") {
        return Err("Nested repositories cannot be staged here.".into());
    }
    let change = entry.and_then(|entry| {
        if unstages(item) {
            entry.staged
        } else {
            entry.unstaged
        }
    });
    let mut paths = vec![item.path.clone()];
    // A copy's source has its own changes, so only a rename takes both names.
    if change == Some(Change::Renamed)
        && let Some(original) = &item.original
    {
        paths.insert(0, original.clone());
    }
    // Git takes a path to include everything below it, and replaces a file
    // that is in the way of a directory.
    let overlaps = entries
        .iter()
        .flat_map(|entry| entry.original_path.iter().chain([&entry.path]))
        .filter(|other| !paths.contains(other))
        .any(|other| {
            paths
                .iter()
                .any(|path| other.starts_with(path) || path.starts_with(other))
        });
    if overlaps {
        return Err("A file and a folder changed places. Use Git for this one.".into());
    }
    Ok(paths)
}

fn review(root: &Path, item: &Item) -> Result<Pending, String> {
    let (repository, prefix) = project(root)?;
    // Read first, so that a concurrent change makes it stale.
    let revision = repository.revision().map_err(|error| error.to_string())?;
    let entries = repository.entries().map_err(|error| error.to_string())?;
    // Also keeps every action to what is listed for this project.
    if !items(&entries, &prefix).contains(item) {
        return Err("The change is no longer as listed. Refresh and try again.".into());
    }
    let paths = affected(&entries, item)?;
    let patch = repository
        .diff_prefix(section(item.section), &paths, MAX_PATCH_BYTES + 1)
        .map_err(|error| error.to_string())?;
    Ok(Pending {
        item: item.clone(),
        paths,
        revision,
        patch: patch.into(),
    })
}

fn apply(root: &Path, pending: &Pending) -> Result<(), String> {
    if review(root, &pending.item)? != *pending {
        return Err("The file or index changed since you reviewed it. Nothing was done.".into());
    }
    let (repository, _) = project(root)?;
    let expected = Some(&pending.revision);
    if unstages(&pending.item) {
        repository.unstage(&pending.paths, expected)
    } else {
        repository.stage(&pending.paths, expected)
    }
    .map(drop)
    .map_err(|error| error.to_string())
}

fn run(cx: &mut Cx, local: Local, job: Job) {
    let state = local.staging;
    state.busy.set(cx, true);
    set(cx, state.pending, None);
    set(cx, state.note, String::new());
    let count = state.job.with_untracked(cx, |job| job.0);
    state.job.set(cx, (count.wrapping_add(1), Some(job)));
}

fn failed(cx: &mut Cx, local: Local, item: &Item, error: &str) {
    let note = format!("{}: {error}", item.path.display());
    local.staging.note.set(cx, note);
}

/// Runs jobs. It outlives the buttons that start them.
pub(super) fn loader(root: PathBuf, local: Local) -> impl View {
    let state = local.staging;
    keyed(
        move |rt| state.job.get(rt),
        move |cx, (_, job)| {
            let root = root.clone();
            match job {
                Some(Job::Review(item)) => {
                    let target = item.clone();
                    background(
                        cx,
                        move || review(&root, &target),
                        move |cx, result| {
                            state.busy.set(cx, false);
                            let (count, open) = local.wanted.with_untracked(cx, Clone::clone);
                            // Another change was chosen in the meantime.
                            if open.as_ref() != Some(&item) {
                                return;
                            }
                            match stopped(result) {
                                Ok(pending) => {
                                    // Show what is about to be staged.
                                    request(cx, local, count, open);
                                    state.pending.set(cx, Some(pending));
                                }
                                Err(error) => failed(cx, local, &item, &error),
                            }
                        },
                    );
                }
                Some(Job::Apply(pending)) => {
                    let item = pending.item.clone();
                    background(
                        cx,
                        move || apply(&root, &pending),
                        move |cx, result| {
                            state.busy.set(cx, false);
                            match stopped(result) {
                                Ok(()) => {
                                    let done = format!("{}d {}.", verb(&item), item.path.display());
                                    state.note.set(cx, done);
                                }
                                Err(error) => failed(cx, local, &item, &error),
                            }
                            local
                                .listing
                                .update(cx, |count| *count = count.wrapping_add(1));
                        },
                    );
                }
                None => {}
            }
            vstack(()).display_none()
        },
    )
}

/// The action for the open change, its confirmation and its outcome.
pub(super) fn view(scheme: Signal<Look>, local: Local) -> impl View {
    let state = local.staging;
    let open = move |rt: &mut Runtime| local.wanted.with(rt, |(_, item)| item.clone());
    vstack((
        button(bind(move |rt| {
            open(rt).map_or_else(String::new, |item| format!("{} File…", verb(&item)))
        }))
        .bg(tone(scheme, |p| p.raised))
        .disabled(bind(move |rt| state.busy.get(rt)))
        .hidden(bind(move |rt| {
            open(rt).is_none() || state.pending.with(rt, Option::is_some)
        }))
        .on_click(move |cx, _| {
            if state.busy.with_untracked(cx, |busy| *busy) {
                return;
            }
            if let Some(item) = local.wanted.with_untracked(cx, |w| w.1.clone()) {
                run(cx, local, Job::Review(item));
            }
        }),
        keyed(
            move |rt| state.pending.get(rt),
            move |_, pending| {
                let Some(pending) = pending else {
                    return vstack(()).display_none().boxed();
                };
                let verb = verb(&pending.item);
                let effect = if unstages(&pending.item) {
                    "Files on disk are not touched."
                } else {
                    "The file is staged as it is now."
                };
                vstack((
                    text(format!("{verb} {}? {effect}", pending.item.label)),
                    hstack((
                        button(format!("Confirm {verb}"))
                            .bg(tone(scheme, |p| p.raised))
                            .text_color(tone(scheme, |p| p.text))
                            .on_click(move |cx, _| run(cx, local, Job::Apply(pending.clone()))),
                        button("Cancel")
                            .bg(tone(scheme, |p| p.raised))
                            .text_color(tone(scheme, |p| p.text))
                            .on_click(move |cx, _| state.pending.set(cx, None)),
                    ))
                    .gap(8.0),
                ))
                .items_stretch()
                .gap(6.0)
                .p(8.0)
                .rounded(8.0)
                .bg(tone(scheme, |p| p.warning))
                .text_color(tone(scheme, |p| p.on_warning))
                .boxed()
            },
        ),
        text(bind(move |rt| state.note.get(rt)))
            .text_size(sized(12.0))
            .text_color(tone(scheme, |p| p.muted)),
    ))
    .items_stretch()
    .gap(6.0)
    .shrink(0.0)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rexcode_git::Repository;
    use tempfile::TempDir;

    use super::super::changes;
    use super::*;

    /// A committed repository holding `files`.
    fn fixture(files: &[&str]) -> anyhow::Result<(TempDir, Repository)> {
        let directory = tempfile::tempdir()?;
        let git = directory.path().join(".git");
        fs::create_dir_all(git.join("objects"))?;
        fs::create_dir_all(git.join("refs/heads"))?;
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n")?;
        fs::write(
            git.join("config"),
            "[user]\nname = Test\nemail = test@example.invalid\n\
             [commit]\ngpgsign = false\n[core]\nhooksPath = /dev/null\n",
        )?;
        let repository = Repository::open(directory.path())?;
        for file in files {
            let path = directory.path().join(file);
            fs::create_dir_all(path.parent().unwrap_or(directory.path()))?;
            fs::write(path, format!("{file}\n"))?;
        }
        let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
        repository.stage(&paths, None)?;
        repository.commit("first", &repository.revision()?)?;
        Ok((directory, repository))
    }

    fn listed(root: &Path, label: &str) -> Item {
        let found = changes(root)
            .unwrap_or_else(|error| panic!("cannot list changes in {root:?}: {error}"));
        found
            .iter()
            .find(|item| &*item.label == label)
            .unwrap_or_else(|| panic!("no {label} in {found:?}"))
            .clone()
    }

    fn labels(root: &Path) -> Vec<String> {
        let found = changes(root)
            .unwrap_or_else(|error| panic!("cannot list changes in {root:?}: {error}"));
        found.iter().map(|item| item.label.to_string()).collect()
    }

    #[test]
    fn stages_and_unstages_only_the_chosen_file() -> anyhow::Result<()> {
        let (directory, _) = fixture(&["a", "b"])?;
        let root = directory.path();
        fs::write(root.join("a"), "new a\n")?;
        fs::write(root.join("b"), "new b\n")?;

        let pending = review(root, &listed(root, "a · modified")).map_err(anyhow::Error::msg)?;
        // Reviewing alone changes nothing.
        assert_eq!(labels(root), ["a · modified", "b · modified"]);
        apply(root, &pending).map_err(anyhow::Error::msg)?;
        assert_eq!(labels(root), ["a · staged modified", "b · modified"]);

        let pending =
            review(root, &listed(root, "a · staged modified")).map_err(anyhow::Error::msg)?;
        apply(root, &pending).map_err(anyhow::Error::msg)?;
        assert_eq!(labels(root), ["a · modified", "b · modified"]);
        assert_eq!(fs::read_to_string(root.join("a"))?, "new a\n");
        Ok(())
    }

    #[test]
    fn does_nothing_once_the_review_is_out_of_date() -> anyhow::Result<()> {
        let (directory, repository) = fixture(&["a", "b"])?;
        let root = directory.path();
        fs::write(root.join("a"), "one\n")?;
        let pending = review(root, &listed(root, "a · modified")).map_err(anyhow::Error::msg)?;
        // The same state in the list, with other contents.
        fs::write(root.join("a"), "two\n")?;
        assert!(apply(root, &pending).is_err());
        assert_eq!(labels(root), ["a · modified"]);

        let pending = review(root, &listed(root, "a · modified")).map_err(anyhow::Error::msg)?;
        fs::write(root.join("b"), "staged elsewhere\n")?;
        repository.stage(&["b".into()], None)?;
        assert!(apply(root, &pending).is_err());
        assert_eq!(labels(root), ["b · staged modified", "a · modified"]);
        Ok(())
    }

    #[test]
    fn keeps_to_the_project_and_takes_both_names_of_a_rename() -> anyhow::Result<()> {
        let (directory, repository) = fixture(&["app/old", "outside"])?;
        let top = directory.path();
        let root = top.join("app");
        fs::rename(root.join("old"), root.join("new"))?;
        fs::write(top.join("outside"), "changed\n")?;
        repository.stage(&["app".into(), "outside".into()], None)?;

        let outside = listed(top, "outside · staged modified");
        assert!(review(&root, &outside).is_err());

        let renamed = listed(&root, "new (from old) · staged renamed");
        let pending = review(&root, &renamed).map_err(anyhow::Error::msg)?;
        assert_eq!(
            pending.paths,
            [PathBuf::from("app/old"), PathBuf::from("app/new")]
        );
        apply(&root, &pending).map_err(anyhow::Error::msg)?;
        assert_eq!(labels(&root), ["old · deleted", "new · untracked"]);
        assert!(labels(top).contains(&"outside · staged modified".to_owned()));
        Ok(())
    }

    #[test]
    fn refuses_a_path_that_would_reach_other_files() -> anyhow::Result<()> {
        let (directory, _) = fixture(&["a"])?;
        let root = directory.path();
        fs::remove_file(root.join("a"))?;
        fs::create_dir(root.join("a"))?;
        fs::write(root.join("a/inside"), "x\n")?;

        assert!(review(root, &listed(root, "a · deleted")).is_err());
        assert!(review(root, &listed(root, "a/inside · untracked")).is_err());
        assert_eq!(labels(root), ["a · deleted", "a/inside · untracked"]);
        Ok(())
    }
}
