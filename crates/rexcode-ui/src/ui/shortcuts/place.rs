//! The current project and its Git branch, as the new chat dialog names them.
//!
//! The branch is read from the repository's `HEAD` file, off the UI thread.
//! No `git` process runs and nothing is written.

use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crownui::prelude::*;

use super::super::App;
use super::super::theme::typography::sized;

/// How long the label waits for a slow filesystem.
const TIMEOUT: Duration = Duration::from_secs(2);
/// Reads that may be running at once, counting those given up on.
const MAX_READS: usize = 4;
/// The largest `HEAD` or `.git` file read.
const MAX_BYTES: u64 = 4096;
/// How many directories, from the project up, are searched for `.git`.
const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Place {
    project: String,
    root: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Head {
    Branch(String),
    /// The abbreviated commit.
    Detached(String),
    NoRepository,
    Unavailable,
}

/// The project Files is on, followed while the window changes.
pub(super) fn current(app: &App) -> impl FnMut(&mut Runtime) -> Option<Place> + 'static + use<> {
    let controller = app.controller.clone();
    let chrome = app.ui.chrome;
    move |rt| {
        // Switching projects shows in the chrome.
        chrome.with(rt, |_| ());
        let controller = controller.try_borrow().ok()?;
        let controller = controller.as_ref()?;
        let root = controller.files().root();
        let project = controller
            .projects()
            .projects
            .iter()
            .find(|project| project.root == root)
            .map_or_else(
                || {
                    root.file_name()
                        .unwrap_or(root.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                },
                |project| project.name.clone(),
            );
        Some(Place {
            project,
            root: root.to_owned(),
        })
    }
}

/// The label for `place`. Each new place is read afresh, and the read for the
/// one before is dropped with its view.
pub(super) fn view(place: impl FnMut(&mut Runtime) -> Option<Place> + 'static) -> impl View {
    keyed(place, |cx, place| {
        let Some(Place { project, root }) = place else {
            return vstack(()).display_none().boxed();
        };
        let head = cx.signal(None);
        cx.spawn(read(root), move |cx, found| head.set(cx, Some(found)));
        text(bind(move |rt| {
            head.with(rt, |head| describe(&project, head.as_ref()))
        }))
        .text_size(sized(12.0))
        .boxed()
    })
}

fn describe(project: &str, head: Option<&Head>) -> String {
    let git = match head {
        None => "Reading branch…".to_owned(),
        Some(Head::Branch(name)) => format!("Branch: {name}"),
        Some(Head::Detached(commit)) => format!("Detached at {commit}"),
        Some(Head::NoRepository) => "No Git repository".to_owned(),
        Some(Head::Unavailable) => "Git branch unavailable".to_owned(),
    };
    format!("Project: {project} · {git}")
}

pub(in crate::ui) fn breadcrumb(app: &App) -> impl View + use<> {
    keyed(current(app), |cx, place| {
        let Some(Place { project, root }) = place else {
            return vstack(()).display_none().boxed();
        };
        let head = cx.signal(None);
        cx.spawn(read(root), move |cx, found| head.set(cx, Some(found)));
        text(bind(move |rt| {
            head.with(rt, |head| {
                let branch = match head {
                    Some(Head::Branch(name) | Head::Detached(name)) => name.as_str(),
                    Some(Head::NoRepository) => "No ref",
                    Some(Head::Unavailable) => "Unavailable",
                    None => "…",
                };
                format!("Local  ›  {project}  ›  {branch}")
            })
        }))
        .truncate()
        .min_w(0.0)
        .text_size(sized(12.0))
        .boxed()
    })
    .min_w(0.0)
}

async fn read(root: PathBuf) -> Head {
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    struct Permit;
    impl Drop for Permit {
        fn drop(&mut self) {
            ACTIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }
    if ACTIVE
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < MAX_READS).then_some(n + 1)
        })
        .is_err()
    {
        return Head::Unavailable;
    }
    let permit = Permit;
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        read_head(&root)
    });
    match tokio::time::timeout(TIMEOUT, task).await {
        Ok(Ok(head)) => head,
        _ => Head::Unavailable,
    }
}

fn read_head(root: &Path) -> Head {
    repository(root).0
}

pub(in crate::ui) fn repository(root: &Path) -> (Head, bool) {
    discover(root, MAX_DEPTH)
}

fn discover(root: &Path, depth: usize) -> (Head, bool) {
    if !root.is_dir() {
        return (Head::Unavailable, false);
    }
    for directory in root.ancestors().take(depth) {
        let dot_git = directory.join(".git");
        let (git_dir, linked) = match fs::metadata(&dot_git) {
            Ok(found) if found.is_dir() => (dot_git, false),
            // A linked worktree or submodule points at its Git directory.
            Ok(_) => {
                let pointer = read_small(&dot_git);
                let Some(target) = pointer
                    .as_deref()
                    .and_then(|text| text.strip_prefix("gitdir: "))
                else {
                    return (Head::Unavailable, false);
                };
                let target = directory.join(target.trim_end_matches(['\r', '\n']));
                let linked = target.join("commondir").is_file();
                (target, linked)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(_) => return (Head::Unavailable, false),
        };
        return (parse_head(&git_dir.join("HEAD")), linked);
    }
    (Head::NoRepository, false)
}

fn parse_head(path: &Path) -> Head {
    // Old repositories may keep `HEAD` as a symbolic link to the branch.
    let text = match fs::read_link(path) {
        Ok(target) => target.to_str().map(|target| format!("ref: {target}")),
        Err(_) => read_small(path),
    };
    let Some(text) = text else {
        return Head::Unavailable;
    };
    let line = text.trim_end_matches(['\r', '\n']);
    if let Some(reference) = line.strip_prefix("ref: ") {
        return match reference.strip_prefix("refs/heads/") {
            // `.invalid` stands in for the branch of a reftable repository.
            Some(name)
                if !name.is_empty() && name != ".invalid" && !name.contains(char::is_control) =>
            {
                Head::Branch(name.to_owned())
            }
            _ => Head::Unavailable,
        };
    }
    match line.get(..7) {
        Some(short)
            if matches!(line.len(), 40 | 64) && line.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            Head::Detached(short.to_owned())
        }
        _ => Head::Unavailable,
    }
}

/// The text of a regular file no larger than [`MAX_BYTES`].
fn read_small(path: &Path) -> Option<String> {
    // Opening a pipe would block.
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= MAX_BYTES).then_some(text)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use ::semantics::{Role, SemanticId, UiAction};
    use ::view::{TaskExecutor, TaskFuture, TaskId};
    use anyhow::Context;
    use crownui::ext::Ui;

    use super::*;

    #[test]
    fn a_branch_is_read_from_the_project_or_above_it() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let git = directory.path().join(".git");
        let nested = directory.path().join("a/b");
        fs::create_dir_all(&nested)?;
        fs::create_dir(&git)?;
        fs::write(git.join("HEAD"), "ref: refs/heads/fix/render-loop\n")?;
        let branch = Head::Branch("fix/render-loop".into());
        assert_eq!(read_head(directory.path()), branch);
        assert_eq!(read_head(&nested), branch);
        Ok(())
    }

    #[test]
    fn a_linked_worktree_may_be_detached() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let tree = directory.path().join("tree");
        let git = directory.path().join("metadata");
        fs::create_dir(&tree)?;
        fs::create_dir(&git)?;
        fs::write(tree.join(".git"), "gitdir: ../metadata\n")?;
        fs::write(git.join("HEAD"), format!("{}\n", "1a2b3c4d".repeat(5)))?;
        assert_eq!(read_head(&tree), Head::Detached("1a2b3c4".into()));
        Ok(())
    }

    #[test]
    fn missing_and_unreadable_repositories_are_told_apart() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        // The system temp directory may itself be a repository.
        assert_eq!(discover(root, 1).0, Head::NoRepository);
        assert_eq!(read_head(&root.join("gone")), Head::Unavailable);

        fs::create_dir(root.join(".git"))?;
        assert_eq!(read_head(root), Head::Unavailable);
        for text in [
            "nonsense",
            "ref: refs/heads/.invalid\n",
            &"a".repeat(MAX_BYTES as usize + 1),
        ] {
            fs::write(root.join(".git/HEAD"), text)?;
            assert_eq!(read_head(root), Head::Unavailable);
        }
        Ok(())
    }

    struct Tasks(mpsc::Sender<TaskId>);

    impl TaskExecutor for Tasks {
        fn spawn(&mut self, id: TaskId, _future: TaskFuture) {
            let _ = self.0.send(id);
        }

        fn cancel(&mut self, _id: TaskId) {}
    }

    fn find(ui: &mut Ui, role: Role, name: &str) -> Option<SemanticId> {
        // Without frames, a resize is what marks the semantic tree stale.
        for size in [900.0, 901.0] {
            ui.set_viewport(Size::new(size, size));
        }
        let tree = ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            let node = tree.get(id)?;
            if node.role == role && node.name.as_deref() == Some(name) {
                return Some(id);
            }
            stack.extend(node.children.iter().copied());
        }
        None
    }

    #[test]
    fn a_read_for_an_earlier_project_is_not_shown() -> anyhow::Result<()> {
        let mut ui = Ui::new(component(|cx| {
            let project = cx.signal("atlas".to_owned());
            vstack((
                button("Switch").on_click(move |cx, _| project.set(cx, "notes".to_owned())),
                view(move |rt| {
                    let project = project.get(rt);
                    Some(Place {
                        root: PathBuf::from(&project),
                        project,
                    })
                }),
            ))
        }));
        let (sender, tasks) = mpsc::channel();
        ui.set_task_executor(Box::new(Tasks(sender)));
        let first = tasks.try_recv()?;
        let loading = "Project: atlas · Reading branch…";
        assert!(find(&mut ui, Role::Text, loading).is_some());

        let switch = find(&mut ui, Role::Button, "Switch").context("no button")?;
        ui.perform(switch, &UiAction::Click)?;
        let second = tasks.try_recv()?;
        ui.complete_task(first, Box::new(Head::Branch("stale".into())));
        let loading = "Project: notes · Reading branch…";
        assert!(find(&mut ui, Role::Text, loading).is_some());

        ui.complete_task(second, Box::new(Head::NoRepository));
        let read = "Project: notes · No Git repository";
        assert!(find(&mut ui, Role::Text, read).is_some());
        Ok(())
    }
}
