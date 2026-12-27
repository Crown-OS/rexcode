//! The Files view: one project directory and one open text file.
//!
//! Disk and Git work runs on other threads. Edits live only here until a save
//! succeeds, and nothing replaces them without the user agreeing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use anyhow::Context;
use rexcode_git::{Entry as GitEntry, EntryKind as GitKind, Repository};
use rexcode_workspace::{Document, EntryKind, Error, Listing, Revision, Saved, Workspace};

/// Project-relative paths with a short description of their Git state.
type GitLabels = BTreeMap<String, &'static str>;

/// One row of the directory listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRow {
    pub path: String,
    pub name: String,
    pub directory: bool,
    /// Empty when unchanged or outside a repository.
    pub git: &'static str,
}

#[derive(Debug)]
struct Open {
    path: String,
    /// The contents on disk that `saved` came from.
    revision: Revision,
    saved: String,
    text: String,
}

impl Open {
    fn dirty(&self) -> bool {
        self.text != self.saved
    }
}

#[derive(Debug)]
struct Loading {
    id: u64,
    /// The edit count the user agreed to discard.
    discard: Option<u64>,
}

#[derive(Debug)]
enum Job {
    List(String),
    Read {
        id: u64,
        path: String,
    },
    Save {
        path: String,
        text: String,
        expected: Option<Revision>,
    },
}

#[derive(Debug)]
enum Update {
    Listed {
        directory: String,
        result: Result<Listing, String>,
    },
    Read {
        id: u64,
        path: String,
        result: Result<Document, String>,
    },
    Saved {
        path: String,
        text: String,
        result: Result<Saved, Error>,
    },
    Git(GitLabels),
}

#[derive(Debug)]
struct Worker {
    jobs: Sender<Job>,
    updates: Receiver<Update>,
    /// For the Git threads.
    sender: Sender<Update>,
}

impl Worker {
    fn start(root: PathBuf) -> anyhow::Result<Self> {
        let (jobs, queue) = mpsc::channel();
        let (sender, updates) = mpsc::channel();
        let results = sender.clone();
        thread::Builder::new()
            .name("project-files".into())
            .spawn(move || {
                let mut workspace = None;
                for job in queue {
                    if results.send(perform(&root, &mut workspace, job)).is_err() {
                        break;
                    }
                }
            })
            .context("cannot start the project files thread")?;
        Ok(Self {
            jobs,
            updates,
            sender,
        })
    }
}

fn perform(root: &Path, workspace: &mut Option<Workspace>, job: Job) -> Update {
    // Retried on every job until the root can be opened.
    let opened = match workspace.take().map_or_else(|| Workspace::open(root), Ok) {
        Ok(open) => Ok(&*workspace.insert(open)),
        Err(error) => Err(error),
    };
    match job {
        Job::List(directory) => {
            let result = opened
                .and_then(|w| w.list(&directory))
                .map_err(|error| error.to_string());
            Update::Listed { directory, result }
        }
        Job::Read { id, path } => {
            let result = opened
                .and_then(|w| w.read(&path))
                .map_err(|error| error.to_string())
                .and_then(|doc| {
                    // CrownUI currently mounts the entire text area. Check on
                    // the worker before handing any rows to the UI thread.
                    if doc.text.len() > 256 * 1024 || doc.text.split('\n').nth(2000).is_some() {
                        return Err("Editor limit exceeded (256 KiB or 2,000 lines). Use rexcode-workspace read for larger files.".into());
                    }
                    Ok(doc)
                });
            Update::Read { id, path, result }
        }
        Job::Save {
            path,
            text,
            expected,
        } => {
            let result = opened.and_then(|w| w.save(&path, &text, expected.as_ref()));
            Update::Saved { path, text, result }
        }
    }
}

/// Empty outside a repository or when Git cannot answer: status is optional.
fn git_labels(root: &Path) -> GitLabels {
    let Ok(root) = root.canonicalize() else {
        return GitLabels::new();
    };
    let Ok(repository) = Repository::open(&root) else {
        return GitLabels::new();
    };
    let (Ok(top), Ok(status)) = (repository.root().canonicalize(), repository.status()) else {
        return GitLabels::new();
    };
    let Ok(prefix) = root.strip_prefix(&top) else {
        return GitLabels::new();
    };
    let mut labels = GitLabels::new();
    for entry in &status.entries {
        let Ok(path) = entry.path.strip_prefix(prefix) else {
            continue;
        };
        for parent in path.ancestors().skip(1) {
            if let Some(parent) = parent.to_str().filter(|p| !p.is_empty()) {
                labels.insert(parent.to_owned(), "changes");
            }
        }
        if let Some(path) = path.to_str() {
            labels.insert(path.to_owned(), git_label(entry));
        }
    }
    labels
}

fn git_label(entry: &GitEntry) -> &'static str {
    match (entry.kind, entry.staged, entry.unstaged) {
        (GitKind::Conflicted, _, _) => "conflict",
        (GitKind::Untracked, _, _) => "untracked",
        (GitKind::Tracked, Some(_), Some(_)) => "staged, modified",
        (GitKind::Tracked, Some(_), None) => "staged",
        (GitKind::Tracked, None, _) => "modified",
    }
}

#[derive(Debug)]
pub struct Files {
    root: PathBuf,
    /// Started when the view is first shown.
    worker: Option<Worker>,
    directory: String,
    listing: Vec<FileRow>,
    listing_version: u64,
    listing_note: String,
    git: GitLabels,
    git_running: bool,
    git_stale: bool,
    open: Option<Open>,
    text_version: u64,
    edits: u64,
    reads: u64,
    loading: Option<Loading>,
    saving: bool,
    /// The file waiting for the user to discard their edits.
    confirm: Option<String>,
    /// Set after a save conflict to the revision now on disk, if the file exists.
    conflict: Option<Option<Revision>>,
    message: String,
}

impl Files {
    pub(crate) fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            worker: None,
            directory: String::new(),
            listing: Vec::new(),
            listing_version: 0,
            listing_note: String::new(),
            git: GitLabels::new(),
            git_running: false,
            git_stale: false,
            open: None,
            text_version: 0,
            edits: 0,
            reads: 0,
            loading: None,
            saving: false,
            confirm: None,
            conflict: None,
            message: String::new(),
        }
    }

    /// The listed directory, relative to the project. Empty is the root.
    pub fn directory(&self) -> &str {
        &self.directory
    }

    pub fn rows(&self) -> &[FileRow] {
        &self.listing
    }

    /// Changes whenever [`Self::rows`] does.
    pub fn rows_version(&self) -> u64 {
        self.listing_version
    }

    /// Loading, empty or truncated listings, or why listing failed.
    pub fn listing_note(&self) -> &str {
        &self.listing_note
    }

    pub fn path(&self) -> Option<&str> {
        self.open.as_ref().map(|open| open.path.as_str())
    }

    /// The editor contents, including unsaved edits.
    pub fn text(&self) -> &str {
        self.open.as_ref().map_or("", |open| &open.text)
    }

    /// Changes when [`Self::text`] is replaced by anything but [`Self::edit`].
    pub fn text_version(&self) -> u64 {
        self.text_version
    }

    pub fn dirty(&self) -> bool {
        self.open.as_ref().is_some_and(Open::dirty)
    }

    pub fn loading(&self) -> bool {
        self.loading.is_some()
    }

    pub fn saving(&self) -> bool {
        self.saving
    }

    pub fn confirm(&self) -> Option<&str> {
        self.confirm.as_deref()
    }

    pub fn conflicted(&self) -> bool {
        self.conflict.is_some()
    }

    /// The outcome of the last load or save.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Starts reading the project, once.
    pub(crate) fn start(&mut self) {
        if self.worker.is_some() {
            return;
        }
        match Worker::start(self.root.clone()) {
            Ok(worker) => {
                self.worker = Some(worker);
                self.refresh();
            }
            Err(error) => self.message = format!("{error:#}"),
        }
    }

    /// Lists the directory again. The open file is left alone.
    pub fn refresh(&mut self) {
        self.listing_note = "Loading…".into();
        self.dispatch(Job::List(self.directory.clone()));
        self.refresh_git();
    }

    pub fn enter(&mut self, directory: &str) {
        directory.clone_into(&mut self.directory);
        self.listing.clear();
        self.listing_version += 1;
        self.refresh();
    }

    pub fn up(&mut self) {
        if self.directory.is_empty() {
            return;
        }
        let parent = self
            .directory
            .rsplit_once('/')
            .map_or("", |(parent, _)| parent)
            .to_owned();
        self.enter(&parent);
    }

    /// Opens a file, asking first if that would lose edits.
    pub fn select(&mut self, path: &str) {
        if self.dirty() {
            self.confirm = Some(path.to_owned());
        } else {
            self.load(path.to_owned(), None);
        }
    }

    /// Reads the open file again, asking first if it has edits.
    pub fn reload(&mut self) {
        if let Some(path) = self.path().map(str::to_owned) {
            self.select(&path);
        }
    }

    pub fn discard(&mut self) {
        if let Some(path) = self.confirm.take() {
            self.load(path, Some(self.edits));
        }
    }

    pub(crate) fn discard_before_close(&mut self) {
        if !self.saving {
            self.open = None;
            self.text_version = self.text_version.wrapping_add(1);
        }
    }

    pub fn keep(&mut self) {
        self.confirm = None;
    }

    pub fn edit(&mut self, text: String) {
        if let Some(open) = &mut self.open
            && open.text != text
        {
            open.text = text;
            self.edits += 1;
            self.message.clear();
        }
    }

    /// Saves the edits if the file on disk is still the one that was read.
    pub fn save(&mut self) {
        // A conflict is only resolved by reloading or overwriting.
        if self.conflict.is_none() && self.dirty() {
            let expected = self.open.as_ref().map(|open| open.revision.clone());
            self.write(expected);
        }
    }

    /// Replaces the version that caused a conflict with the editor contents.
    /// A further change on disk conflicts again.
    pub fn overwrite(&mut self) {
        if let Some(current) = self.conflict.clone() {
            self.write(current);
        }
    }

    /// Applies finished work without blocking. Returns whether anything arrived.
    pub(crate) fn tick(&mut self) -> bool {
        let mut received = false;
        while let Some(update) = self
            .worker
            .as_ref()
            .and_then(|worker| worker.updates.try_recv().ok())
        {
            received = true;
            self.apply(update);
        }
        received
    }

    fn load(&mut self, path: String, discard: Option<u64>) {
        self.reads += 1;
        self.loading = Some(Loading {
            id: self.reads,
            discard,
        });
        self.confirm = None;
        self.message.clear();
        self.dispatch(Job::Read {
            id: self.reads,
            path,
        });
    }

    fn write(&mut self, expected: Option<Revision>) {
        let Some(open) = &self.open else { return };
        if self.saving {
            return;
        }
        let job = Job::Save {
            path: open.path.clone(),
            text: open.text.clone(),
            expected,
        };
        self.saving = true;
        self.message.clear();
        self.dispatch(job);
    }

    fn dispatch(&mut self, job: Job) {
        let sent = self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.jobs.send(job).is_ok());
        if !sent {
            self.saving = false;
            self.loading = None;
            self.message = "The project files thread stopped.".into();
        }
    }

    fn refresh_git(&mut self) {
        let Some(worker) = &self.worker else { return };
        if self.git_running {
            self.git_stale = true;
            return;
        }
        let root = self.root.clone();
        let sender = worker.sender.clone();
        // A thread of its own, so a slow repository does not delay file access.
        self.git_running = thread::Builder::new()
            .name("project-git".into())
            .spawn(move || {
                let _ = sender.send(Update::Git(git_labels(&root)));
            })
            .is_ok();
    }

    fn apply(&mut self, update: Update) {
        match update {
            Update::Listed { directory, result } => {
                if directory == self.directory {
                    self.listed(result);
                }
            }
            Update::Read { id, path, result } => self.read(id, path, result),
            Update::Saved { path, text, result } => self.saved(&path, text, result),
            Update::Git(labels) => {
                self.git_running = false;
                self.git = labels;
                for row in &mut self.listing {
                    row.git = self.git.get(&row.path).copied().unwrap_or_default();
                }
                self.listing_version += 1;
                if std::mem::take(&mut self.git_stale) {
                    self.refresh_git();
                }
            }
        }
    }

    fn listed(&mut self, result: Result<Listing, String>) {
        self.listing_version += 1;
        let listing = match result {
            Ok(listing) => listing,
            Err(error) => {
                self.listing.clear();
                self.listing_note = error;
                return;
            }
        };
        self.listing = listing
            .entries
            .into_iter()
            .map(|entry| {
                let name = entry.path.rsplit('/').next().unwrap_or_default();
                let name = match entry.kind {
                    EntryKind::Directory => format!("{name}/"),
                    EntryKind::Symlink => format!("{name} (link)"),
                    EntryKind::File | EntryKind::Other => name.to_owned(),
                };
                FileRow {
                    name,
                    directory: entry.kind == EntryKind::Directory,
                    git: self.git.get(&entry.path).copied().unwrap_or_default(),
                    path: entry.path,
                }
            })
            .collect();
        // Stable, so names stay sorted within each group.
        self.listing.sort_by_key(|row| !row.directory);
        self.listing_note = if listing.truncated {
            "Only part of this directory is shown.".into()
        } else if listing.skipped > 0 {
            "Names that are not UTF-8 are not shown.".into()
        } else if self.listing.is_empty() {
            "This directory is empty.".into()
        } else {
            String::new()
        };
    }

    fn read(&mut self, id: u64, path: String, result: Result<Document, String>) {
        // Only the latest request counts.
        let Some(loading) = self.loading.take_if(|loading| loading.id == id) else {
            return;
        };
        let document = match result {
            Ok(document) => document,
            Err(error) => {
                self.message = format!("Could not open {path}: {error}");
                return;
            }
        };
        // Typed while the file was loading.
        if self.dirty() && loading.discard != Some(self.edits) {
            self.confirm = Some(path);
            return;
        }
        self.open = Some(Open {
            path,
            revision: document.revision,
            saved: document.text.clone(),
            text: document.text,
        });
        self.conflict = None;
        self.text_version += 1;
    }

    fn saved(&mut self, path: &str, text: String, result: Result<Saved, Error>) {
        self.saving = false;
        let open = self.open.as_mut().filter(|open| open.path == path);
        match result {
            Ok(saved) => {
                if let Some(open) = open {
                    open.revision = saved.revision;
                    open.saved = text;
                    self.conflict = None;
                }
                self.message = if saved.durable {
                    format!("Saved {path}")
                } else {
                    format!("Saved {path}, but it may not survive a power failure.")
                };
                self.refresh_git();
            }
            Err(Error::Conflict { current }) if open.is_some() => {
                self.message = if current.is_some() {
                    format!("{path} changed on disk. Your edits are not saved.")
                } else {
                    format!("{path} was removed from disk. Your edits are not saved.")
                };
                self.conflict = Some(current);
            }
            Err(error) => self.message = format!("Could not save {path}: {error}"),
        }
    }
}
