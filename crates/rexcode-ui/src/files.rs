//! The Files view: a tree of one project directory and one open text file.
//!
//! Disk and Git work runs on other threads. Edits live only here until a save
//! succeeds, and nothing replaces them without the user agreeing.
//!
//! Folders are listed when first expanded. The files thread also watches the
//! listed directories and the open file, and reports them only when they differ
//! from what was last reported. A changed file replaces the editor's text only
//! if that has no unsaved edits.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context;
use rexcode_git::{Entry as GitEntry, EntryKind as GitKind, Repository};
use rexcode_workspace::{Document, EntryKind, Error, Listing, Revision, Saved, Workspace};

use crate::ui::files::picture::{self, Picture};

/// How often the listed directory and open file are checked.
const WATCH_INTERVAL: Duration = Duration::from_millis(400);
/// A write this close to the last one may leave the file's metadata unchanged
/// on filesystems with coarse timestamps.
const UNSETTLED: Duration = Duration::from_secs(2);
/// How long typing has to stop before autosave writes the file.
const AUTOSAVE_DELAY: Duration = Duration::from_secs(1);

/// Project-relative paths with a short description of their Git state.
type GitLabels = BTreeMap<String, &'static str>;

/// One visible row of the tree. `path` identifies it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileRow {
    pub path: String,
    pub name: String,
    pub directory: bool,
    /// Empty when unchanged or outside a repository.
    pub git: &'static str,
    /// Folders between this row and the listed directory.
    pub depth: usize,
    pub expanded: bool,
    pub selected: bool,
    /// Why an expanded folder shows nothing, or not everything.
    pub note: String,
}

/// A directory that has been asked for.
#[derive(Debug, Default)]
struct Folder {
    /// Its entries, without what [`Files::append`] fills in.
    rows: Vec<FileRow>,
    note: String,
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// Whether `path` is `directory` or inside it. Empty is the root.
fn within(path: &str, directory: &str) -> bool {
    directory.is_empty()
        || path
            .strip_prefix(directory)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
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

/// An open image. Nothing about it can be edited.
#[derive(Debug)]
struct OpenPicture {
    path: String,
    /// The read that produced it, which tells a reload apart.
    id: u64,
    image: Arc<Picture>,
}

#[derive(Debug)]
struct Loading {
    id: u64,
    /// The edit count the user agreed to discard.
    discard: Option<u64>,
}

#[derive(Debug)]
enum Job {
    /// Lists a directory and watches it.
    List(String),
    /// Stops watching a directory and those inside it.
    Unwatch(String),
    Read {
        id: u64,
        path: String,
    },
    Picture {
        id: u64,
        path: String,
    },
    Save {
        path: String,
        text: String,
        expected: Option<Revision>,
    },
    /// The file now in the editor and the revision it was read at.
    Watch(Option<(String, Revision)>),
}

#[derive(Debug)]
enum Update {
    Listed {
        directory: String,
        result: Result<Listing, String>,
        /// Found by watching rather than asked for.
        external: bool,
    },
    Read {
        id: u64,
        path: String,
        result: Result<Document, String>,
    },
    Picture {
        id: u64,
        path: String,
        result: Result<Picture, String>,
    },
    Saved {
        path: String,
        text: String,
        result: Result<Saved, Error>,
    },
    /// The watched file changed on disk. `None` means it was removed.
    Changed {
        path: String,
        result: Result<Option<Document>, String>,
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
            .spawn(move || serve(root, &queue, &results))
            .context("cannot start the project files thread")?;
        Ok(Self {
            jobs,
            updates,
            sender,
        })
    }
}

/// The metadata that changes when a file is written or replaced, or when a
/// directory gains, loses or renames an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    mode: u32,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

/// What was at a path when it was last examined.
#[derive(Debug, Default)]
struct Seen(Option<Option<Stamp>>);

impl Seen {
    /// Whether `path` has to be read again. Costs one `lstat`, which is only a
    /// hint: reading still goes through the [`Workspace`] and its checks.
    fn stale(&mut self, path: &Path) -> bool {
        let metadata = std::fs::symlink_metadata(path).ok();
        let recent = metadata
            .as_ref()
            .and_then(|m| m.modified().ok())
            .is_some_and(|at| {
                SystemTime::now()
                    .duration_since(at)
                    .unwrap_or_else(|ahead| ahead.duration())
                    < UNSETTLED
            });
        let stamp = metadata.map(|m| Stamp {
            device: m.dev(),
            inode: m.ino(),
            mode: m.mode(),
            size: m.size(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        });
        if self.0 == Some(stamp) {
            return false;
        }
        // Not remembered while recent, so that the next check reads it again.
        self.0 = (!recent).then_some(stamp);
        true
    }
}

/// The parts of a listing that are shown, to tell whether it changed.
type Shown = Result<(Vec<(String, EntryKind)>, bool, usize), String>;

fn shown(result: &Result<Listing, String>) -> Shown {
    match result {
        Ok(listing) => Ok((
            listing
                .entries
                .iter()
                .map(|entry| (entry.path.clone(), entry.kind))
                .collect(),
            listing.truncated,
            listing.skipped,
        )),
        Err(error) => Err(error.clone()),
    }
}

#[derive(Debug)]
struct WatchedDirectory {
    seen: Seen,
    reported: Shown,
}

#[derive(Debug)]
struct WatchedFile {
    path: String,
    seen: Seen,
    /// The revision the view knows of, `None` once removed, or why the file
    /// could not be read.
    reported: Result<Option<Revision>, String>,
}

/// The files thread's record of what the view has been told.
#[derive(Debug)]
struct Watch {
    root: PathBuf,
    cursor: Option<String>,
    directories: BTreeMap<String, WatchedDirectory>,
    file: Option<WatchedFile>,
}

impl Watch {
    /// Lists a directory and watches it from now on.
    fn list(&mut self, workspace: &Workspace, path: &str) -> Result<Listing, String> {
        let mut seen = Seen::default();
        // Examined first, so a change made while listing is not missed.
        seen.stale(&self.root.join(path));
        let result = workspace.list(path).map_err(|error| error.to_string());
        let reported = shown(&result);
        self.directories
            .insert(path.to_owned(), WatchedDirectory { seen, reported });
        result
    }

    /// Watches the file the view has adopted. It is read once at the next check
    /// in case it changed since.
    fn file(&mut self, file: Option<(String, Revision)>) {
        self.file = file.map(|(path, revision)| WatchedFile {
            path,
            seen: Seen::default(),
            reported: Ok(Some(revision)),
        });
    }

    /// Takes note of a save, so that it is not reported as an outside change.
    fn saved(&mut self, path: &str, result: &Result<Saved, Error>) {
        let Some(file) = self.file.as_mut().filter(|file| file.path == path) else {
            return;
        };
        match result {
            Ok(saved) => file.reported = Ok(Some(saved.revision.clone())),
            Err(Error::Conflict { current }) => file.reported = Ok(current.clone()),
            Err(_) => return,
        }
        file.seen = Seen::default();
    }

    /// Reports what differs from what the view was last told.
    fn poll(&mut self, workspace: &Workspace) -> Vec<Update> {
        let mut updates = self.poll_directories(workspace);
        updates.extend(self.poll_file(workspace));
        updates
    }

    fn poll_directories(&mut self, workspace: &Workspace) -> Vec<Update> {
        let mut updates = Vec::new();
        use std::ops::Bound::{Excluded, Unbounded};
        // Bound filesystem probes per tick even with many expanded folders.
        const BATCH: usize = 64;
        let start = self.cursor.take().map_or(Unbounded, Excluded);
        let mut iter = self.directories.range_mut((start, Unbounded)).peekable();
        for n in 1..=BATCH {
            let Some((path, directory)) = iter.next() else {
                break;
            };
            if n == BATCH && iter.peek().is_some() {
                self.cursor = Some(path.clone());
            }
            if !directory.seen.stale(&self.root.join(path)) {
                continue;
            }
            let result = workspace.list(path).map_err(|error| error.to_string());
            let now = shown(&result);
            if now != directory.reported {
                directory.reported = now;
                updates.push(Update::Listed {
                    directory: path.clone(),
                    result,
                    external: true,
                });
            }
        }
        updates
    }

    fn poll_file(&mut self, workspace: &Workspace) -> Option<Update> {
        let file = self.file.as_mut()?;
        if !file.seen.stale(&self.root.join(&file.path)) {
            return None;
        }
        let result = match workspace.read(&file.path) {
            Ok(document) => editable(document).map(Some),
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.to_string()),
        };
        let now = match &result {
            Ok(document) => Ok(document.as_ref().map(|d| d.revision.clone())),
            Err(error) => Err(error.clone()),
        };
        if now == file.reported {
            return None;
        }
        file.reported = now;
        Some(Update::Changed {
            path: file.path.clone(),
            result,
        })
    }
}

/// Runs jobs and watches between them until [`Files`] is dropped.
fn serve(root: PathBuf, queue: &Receiver<Job>, results: &Sender<Update>) {
    let mut workspace = None;
    let mut watch = Watch {
        root,
        cursor: None,
        directories: BTreeMap::new(),
        file: None,
    };
    let mut due = Instant::now() + WATCH_INTERVAL;
    loop {
        match queue.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(job) => {
                if let Some(update) = perform(&mut workspace, &mut watch, job)
                    && results.send(update).is_err()
                {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        // Checked after jobs too, so that a busy queue cannot starve it.
        if Instant::now() >= due {
            if let Some(workspace) = &workspace {
                for update in watch.poll(workspace) {
                    if results.send(update).is_err() {
                        return;
                    }
                }
            }
            due = Instant::now() + WATCH_INTERVAL;
        }
    }
}

fn perform(workspace: &mut Option<Workspace>, watch: &mut Watch, job: Job) -> Option<Update> {
    // Retried on every job until the root can be opened.
    let opened = match workspace
        .take()
        .map_or_else(|| Workspace::open(&watch.root), Ok)
    {
        Ok(open) => Ok(&*workspace.insert(open)),
        Err(error) => Err(error),
    };
    Some(match job {
        Job::List(directory) => {
            let result = match opened {
                Ok(workspace) => watch.list(workspace, &directory),
                Err(error) => Err(error.to_string()),
            };
            Update::Listed {
                directory,
                result,
                external: false,
            }
        }
        Job::Read { id, path } => {
            let result = opened
                .and_then(|w| w.read(&path))
                .map_err(|error| error.to_string())
                .and_then(editable);
            Update::Read { id, path, result }
        }
        Job::Picture { id, path } => {
            let result = opened
                .map_err(|e| e.to_string())
                .and_then(|w| picture::load(w, &path));
            Update::Picture { id, path, result }
        }
        Job::Save {
            path,
            text,
            expected,
        } => {
            let result = opened.and_then(|w| w.save(&path, &text, expected.as_ref()));
            watch.saved(&path, &result);
            Update::Saved { path, text, result }
        }
        Job::Unwatch(directory) => {
            watch
                .directories
                .retain(|path, _| !within(path, &directory));
            return None;
        }
        Job::Watch(file) => {
            watch.file(file);
            return None;
        }
    })
}

/// CrownUI currently mounts the entire text area. Check on the worker before
/// handing any rows to the UI thread.
fn editable(document: Document) -> Result<Document, String> {
    if document.text.len() > 256 * 1024 || document.text.split('\n').nth(2000).is_some() {
        return Err("Editor limit exceeded (256 KiB or 2,000 lines). Use rexcode-workspace read for larger files.".into());
    }
    Ok(document)
}

/// Empty outside a repository or when Git cannot answer: status is optional.
fn git_labels(root: &Path) -> GitLabels {
    let Ok(root) = root.canonicalize() else {
        return GitLabels::new();
    };
    let Ok(repository) = Repository::open(&root) else {
        return GitLabels::new();
    };
    let (Ok(top), Ok(status)) = (repository.root().canonicalize(), repository.entries()) else {
        return GitLabels::new();
    };
    let Ok(prefix) = root.strip_prefix(&top) else {
        return GitLabels::new();
    };
    let mut labels = GitLabels::new();
    for entry in &status {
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
    /// The listed directory and the expanded folders being shown.
    folders: BTreeMap<String, Folder>,
    /// Folders the user opened, kept while they are out of sight.
    expanded: BTreeSet<String>,
    selected: Option<String>,
    /// The visible rows of the tree.
    listing: Vec<FileRow>,
    listing_version: u64,
    git: GitLabels,
    git_running: bool,
    git_stale: bool,
    open: Option<Open>,
    /// Shown instead of `open`; never both.
    picture: Option<OpenPicture>,
    text_version: u64,
    edits: u64,
    reads: u64,
    loading: Option<Loading>,
    saving: bool,
    /// The file waiting for the user to discard their edits.
    confirm: Option<String>,
    /// Set when the disk no longer matches what the editor is based on, to the
    /// revision now there, if the file exists.
    conflict: Option<Option<Revision>>,
    message: String,
    /// Off until the user asks for it.
    autosave: bool,
    /// The last edit that autosave still has to write.
    typed: Option<Instant>,
    hide_dotfiles: bool,
}

impl Files {
    pub(crate) fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            worker: None,
            directory: String::new(),
            folders: BTreeMap::new(),
            expanded: BTreeSet::new(),
            selected: None,
            listing: Vec::new(),
            listing_version: 0,
            git: GitLabels::new(),
            git_running: false,
            git_stale: false,
            open: None,
            picture: None,
            text_version: 0,
            edits: 0,
            reads: 0,
            loading: None,
            saving: false,
            confirm: None,
            conflict: None,
            message: String::new(),
            autosave: false,
            typed: None,
            hide_dotfiles: false,
        }
    }

    pub fn autosave(&self) -> bool {
        self.autosave
    }

    /// Saves edits made from now on once typing stops. A conflict, or a
    /// question about discarding edits, is always left to the user.
    pub fn set_autosave(&mut self, on: bool) {
        self.autosave = on;
        if !on {
            self.typed = None;
        }
    }

    /// Restarts the wait, while something else is asking about the edits.
    pub(crate) fn hold_autosave(&mut self) {
        if let Some(typed) = &mut self.typed {
            *typed = Instant::now();
        }
    }

    pub fn hide_dotfiles(&self) -> bool {
        self.hide_dotfiles
    }

    /// Only a choice about what to show: [`Self::rows`] keeps every entry.
    pub fn set_hide_dotfiles(&mut self, hide: bool) {
        self.hide_dotfiles = hide;
    }

    /// The project directory.
    pub(crate) fn root(&self) -> &Path {
        &self.root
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
        self.folders
            .get(&self.directory)
            .map_or("", |folder| &folder.note)
    }

    /// Highlights a row without opening it.
    pub fn mark(&mut self, path: &str) {
        if self.selected.as_deref() != Some(path) {
            self.selected = Some(path.to_owned());
            self.rebuild();
        }
    }

    /// Expands or collapses a folder, on its own, and selects it. Folders
    /// inside it stay as they were for the next time.
    pub fn toggle(&mut self, path: &str) {
        self.selected = Some(path.to_owned());
        if self.expanded.remove(path) {
            self.forget(path);
        } else {
            self.expanded.insert(path.to_owned());
            self.request(path);
        }
        self.rebuild();
    }

    /// Asks for a folder's entries.
    fn request(&mut self, path: &str) {
        let folder = self.folders.entry(path.to_owned()).or_default();
        folder.note = "Loading…".into();
        self.dispatch(Job::List(path.to_owned()));
    }

    /// Drops the entries of a directory and of those inside it.
    fn forget(&mut self, directory: &str) {
        self.folders.retain(|path, _| !within(path, directory));
        self.dispatch(Job::Unwatch(directory.to_owned()));
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::new();
        self.append(&self.directory, 0, &mut rows);
        if rows != self.listing {
            self.listing = rows;
            self.listing_version += 1;
        }
    }

    fn append(&self, directory: &str, depth: usize, rows: &mut Vec<FileRow>) {
        let Some(folder) = self.folders.get(directory) else {
            return;
        };
        for entry in &folder.rows {
            let expanded = entry.directory && self.expanded.contains(&entry.path);
            let note = self.folders.get(&entry.path).filter(|_| expanded);
            rows.push(FileRow {
                git: self.git.get(&entry.path).copied().unwrap_or_default(),
                depth,
                expanded,
                selected: self.selected.as_deref() == Some(entry.path.as_str()),
                note: note.map_or_else(String::new, |child| child.note.clone()),
                ..entry.clone()
            });
            if expanded {
                self.append(&entry.path, depth + 1, rows);
            }
        }
    }

    pub fn path(&self) -> Option<&str> {
        let picture = self.picture.as_ref().map(|picture| picture.path.as_str());
        self.open
            .as_ref()
            .map(|open| open.path.as_str())
            .or(picture)
    }

    /// The open image, if the open file is one.
    pub(crate) fn picture(&self) -> Option<Arc<Picture>> {
        self.picture
            .as_ref()
            .map(|picture| Arc::clone(&picture.image))
    }

    /// Changes each time an image is read.
    pub(crate) fn picture_id(&self) -> Option<u64> {
        self.picture.as_ref().map(|picture| picture.id)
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

    /// The outcome of the last load or save, or news of the file on disk.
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

    /// Lists the shown directories again. The open file is left alone.
    pub fn refresh(&mut self) {
        let others: Vec<_> = self
            .folders
            .keys()
            .filter(|path| **path != self.directory)
            .cloned()
            .collect();
        self.request(&self.directory.clone());
        for path in others {
            self.dispatch(Job::List(path));
        }
        self.refresh_git();
    }

    pub fn enter(&mut self, directory: &str) {
        directory.clone_into(&mut self.directory);
        self.forget("");
        self.listing.clear();
        self.listing_version += 1;
        self.refresh();
    }

    pub fn up(&mut self) {
        if self.directory.is_empty() {
            return;
        }
        let parent = parent(&self.directory).to_owned();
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
            // Even if the load fails, these edits were not wanted on disk.
            self.typed = None;
            self.load(path, Some(self.edits));
        }
    }

    pub(crate) fn discard_before_close(&mut self) {
        if !self.saving {
            self.open = None;
            self.conflict = None;
            self.typed = None;
            self.text_version = self.text_version.wrapping_add(1);
            self.dispatch(Job::Watch(None));
        }
    }

    pub fn keep(&mut self) {
        self.confirm = None;
        self.hold_autosave();
    }

    pub fn edit(&mut self, text: String) {
        if let Some(open) = &mut self.open
            && open.text != text
        {
            open.text = text;
            self.edits += 1;
            self.message.clear();
            if self.autosave {
                self.typed = Some(Instant::now());
            }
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
        // After the updates, so that news of the disk is heeded first.
        received | self.save_when_idle()
    }

    /// Returns whether an autosave was started.
    fn save_when_idle(&mut self) -> bool {
        let Some(typed) = self.typed else {
            return false;
        };
        // A conflict cancels the pending save: the file being put back later
        // must not make an old edit write itself.
        if self.conflict.is_some() || (!self.saving && !self.dirty()) {
            self.typed = None;
            return false;
        }
        let busy = self.saving || self.loading.is_some() || self.confirm.is_some();
        if busy || typed.elapsed() < AUTOSAVE_DELAY {
            return false;
        }
        // Tried once. After a failure, only another edit tries again.
        self.save();
        true
    }

    fn load(&mut self, path: String, discard: Option<u64>) {
        self.reads += 1;
        self.loading = Some(Loading {
            id: self.reads,
            discard,
        });
        self.confirm = None;
        self.message.clear();
        let id = self.reads;
        self.dispatch(if picture::is_picture(&path) {
            Job::Picture { id, path }
        } else {
            Job::Read { id, path }
        });
    }

    fn read_picture(&mut self, id: u64, path: String, result: Result<Picture, String>) {
        let Some(loading) = self.loading.take_if(|loading| loading.id == id) else {
            return;
        };
        let image = match result {
            Ok(image) => Arc::new(image),
            Err(error) => {
                self.message = format!("Could not open {path}: {error}");
                return;
            }
        };
        // Typed while the image was loading.
        if self.dirty() && loading.discard != Some(self.edits) {
            self.confirm = Some(path);
            return;
        }
        self.mark(&path);
        self.open = None;
        self.picture = Some(OpenPicture { path, id, image });
        self.conflict = None;
        self.typed = None;
        self.text_version += 1;
        self.dispatch(Job::Watch(None));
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
        self.typed = None;
        self.message.clear();
        self.dispatch(job);
    }

    fn dispatch(&mut self, job: Job) {
        // Nothing to stop watching before the view was ever shown.
        if self.worker.is_none() && matches!(job, Job::Watch(None) | Job::Unwatch(_)) {
            return;
        }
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
            Update::Listed {
                directory,
                result,
                external,
            } => {
                // Not one that was collapsed or left in the meantime.
                if self.folders.contains_key(&directory) {
                    self.listed(&directory, result);
                    if external {
                        self.refresh_git();
                    }
                }
            }
            Update::Read { id, path, result } => self.read(id, path, result),
            Update::Picture { id, path, result } => self.read_picture(id, path, result),
            Update::Saved { path, text, result } => self.saved(&path, text, result),
            Update::Changed { path, result } => self.changed(&path, result),
            Update::Git(labels) => {
                self.git_running = false;
                self.git = labels;
                self.rebuild();
                if std::mem::take(&mut self.git_stale) {
                    self.refresh_git();
                }
            }
        }
    }

    fn listed(&mut self, directory: &str, result: Result<Listing, String>) {
        let listing = match result {
            Ok(listing) => listing,
            Err(error) => {
                // It stays watched, so that it can come back. What was
                // inside it does not.
                let inside: Vec<_> = self
                    .folders
                    .keys()
                    .filter(|path| *path != directory && within(path, directory))
                    .cloned()
                    .collect();
                for path in inside {
                    self.forget(&path);
                }
                let folder = Folder {
                    rows: Vec::new(),
                    note: error,
                };
                self.folders.insert(directory.to_owned(), folder);
                self.rebuild();
                return;
            }
        };
        let mut rows: Vec<_> = listing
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
                    path: entry.path,
                    ..FileRow::default()
                }
            })
            .collect();
        // Stable, so names stay sorted within each group.
        rows.sort_by_key(|row| !row.directory);
        let note = if listing.truncated {
            "Only part of this directory is shown.".into()
        } else if listing.skipped > 0 {
            "Names that are not UTF-8 are not shown.".into()
        } else if rows.is_empty() {
            "This directory is empty.".into()
        } else {
            String::new()
        };

        // Expanded folders that are gone. A partial listing cannot tell.
        if !listing.truncated {
            let present: BTreeSet<&str> = rows
                .iter()
                .filter(|row| row.directory)
                .map(|row| row.path.as_str())
                .collect();
            let gone: Vec<_> = self
                .expanded
                .iter()
                .filter(|path| parent(path) == directory && !present.contains(path.as_str()))
                .cloned()
                .collect();
            for path in gone {
                self.expanded.retain(|open| !within(open, &path));
                self.forget(&path);
            }
        }
        // Folders left expanded from before are listed as they come into view.
        let wanted: Vec<_> = rows
            .iter()
            .filter(|row| {
                row.directory
                    && self.expanded.contains(&row.path)
                    && !self.folders.contains_key(&row.path)
            })
            .map(|row| row.path.clone())
            .collect();
        self.folders
            .insert(directory.to_owned(), Folder { rows, note });
        for path in wanted {
            self.request(&path);
        }
        self.rebuild();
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
        let watched = (path.clone(), document.revision.clone());
        self.mark(&path);
        self.picture = None;
        self.open = Some(Open {
            path,
            revision: document.revision,
            saved: document.text.clone(),
            text: document.text,
        });
        self.conflict = None;
        self.typed = None;
        self.text_version += 1;
        self.dispatch(Job::Watch(Some(watched)));
    }

    /// The open file is no longer what the files thread last saw.
    fn changed(&mut self, path: &str, result: Result<Option<Document>, String>) {
        let Some(open) = self.open.as_mut().filter(|open| open.path == path) else {
            return;
        };
        let document = match result {
            Ok(Some(document)) => document,
            Ok(None) => {
                self.conflict.get_or_insert(None);
                self.message = removed(path);
                self.refresh_git();
                return;
            }
            Err(error) => {
                self.message = format!("{path} changed on disk and cannot be shown: {error}");
                self.refresh_git();
                return;
            }
        };
        if document.revision == open.revision {
            // Put back as it was, or news of what is already here.
            if self.conflict.take().is_some() {
                self.message.clear();
                self.refresh_git();
            }
            return;
        }
        if open.dirty() && open.text != document.text {
            self.message = modified(path);
            // Overwrite must still compare against the version first shown.
            self.conflict.get_or_insert(Some(document.revision));
        } else {
            open.revision = document.revision;
            if open.text != document.text {
                open.text.clone_from(&document.text);
                self.text_version += 1;
                self.message = format!("Reloaded {path} after it changed on disk.");
            } else {
                self.message.clear();
            }
            open.saved = document.text;
            self.conflict = None;
        }
        self.refresh_git();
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
                    modified(path)
                } else {
                    removed(path)
                };
                self.conflict = Some(current);
            }
            Err(error) => self.message = format!("Could not save {path}: {error}"),
        }
    }
}

fn modified(path: &str) -> String {
    format!("{path} changed on disk. Your edits are not saved.")
}

fn removed(path: &str) -> String {
    format!("{path} was removed from disk. Your edits are not saved.")
}

#[cfg(test)]
mod autosave_tests {
    use super::*;
    #[test]
    fn undo_during_save_keeps_the_next_deadline() {
        let mut files = Files::new(".");
        files.saving = true;
        files.typed = Some(Instant::now());
        assert!(!files.save_when_idle());
        assert!(files.typed.is_some());
        files.saving = false;
        assert!(!files.save_when_idle());
        assert!(files.typed.is_none());
    }
}
