//! Connects the model to the daemon worker and the chat list.

use std::collections::{BTreeSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use anyhow::Context;
use rexcode_cli::{Client, paths, request};
use rexcode_protocol::{CommandId, ConversationId};

use crate::bots::{self, Bot, Profiles};
use crate::drafts::Drafts;
use crate::files::Files;
use crate::index::Index;
use crate::model::{Model, Reference, Screen, compose_message};
use crate::new_chat::{self, Choice};
use crate::tasks::{Dashboard, RUN_PATH};
use crate::ui::projects::{self, Registry};
use crate::worker::{Job, Transport, Worker};

const INDEX_NAME: &str = "ui-conversations.json";
/// The most first prompts kept waiting or retryable at once.
const MAX_STARTS: usize = 8;
const MAX_TITLE_CHARS: usize = 60;

/// A first prompt waiting for the daemon to create its chat. The text itself
/// stays in the chat's draft; this copy detects edits and repeated starts.
struct Start {
    id: ConversationId,
    text: String,
    project: Option<u64>,
    choice: Choice,
    /// Creation was rejected or unconfirmed: never send without being asked.
    failed: bool,
    /// A subscription asked for here is unanswered.
    asking: bool,
}

/// The first line with any text, on one line and at most [`MAX_TITLE_CHARS`].
fn prompt_title(text: &str) -> String {
    let mut title = String::new();
    let mut length = 0;
    let visible = |word: &&str| word.chars().any(|c| !c.is_control());
    let line = text
        .lines()
        .find(|l| l.split_whitespace().any(|w| visible(&w)));
    for word in line.unwrap_or_default().split_whitespace().filter(visible) {
        let space = (!title.is_empty()).then_some(' ');
        for c in space
            .into_iter()
            .chain(word.chars().filter(|c| !c.is_control()))
        {
            if length == MAX_TITLE_CHARS {
                title.pop();
                title.push('…');
                return title;
            }
            title.push(c);
            length += 1;
        }
    }
    if title.is_empty() {
        title.push_str("New chat");
    }
    title
}

pub struct Controller {
    model: Model,
    worker: Worker,
    /// `None` if the list could not be read, so that it is never overwritten.
    index: Option<Index>,
    saved: usize,
    /// Whether the last tick changed nothing but the text of final messages.
    tail_only: bool,
    /// The chats whose final message grew in the last tick.
    streamed: Vec<ConversationId>,
    pending_frames: Vec<ConversationId>,
    run_path: Option<OsString>,
    dashboard: Dashboard,
    error: Option<String>,
    files: Files,
    projects: Registry,
    /// Bots as last read or written by this window.
    bots: Profiles,
    pub(crate) bots_revision: u64,
    /// What the sidebar hides, including changes still being written.
    archived: BTreeSet<ConversationId>,
    /// The archive as last known to be on disk.
    stored: BTreeSet<ConversationId>,
    /// Unanswered writes, oldest first.
    writes: VecDeque<(ConversationId, bool)>,
    /// `None` without a readable chat list.
    archive: Option<ArchiveWriter>,
    /// `None` without a readable chat list.
    drafts: Option<Drafts>,
    /// The latest draft write failure, until a write succeeds.
    draft_error: Option<String>,
    /// Whether closing was already held back for that failure.
    draft_warned: bool,
    /// Whether closing was already held back for queued messages.
    queue_warned: bool,
    /// First prompts from [`Controller::start_prompt`], oldest first.
    starts: Vec<Start>,
}

/// One thread that writes archive changes in order, away from the UI thread.
/// Dropping it waits for the writes already queued.
struct ArchiveWriter {
    jobs: Option<Sender<(ConversationId, bool)>>,
    results: Receiver<Result<(), String>>,
    thread: Option<JoinHandle<()>>,
}

impl ArchiveWriter {
    fn start(index: Index) -> anyhow::Result<Self> {
        let (jobs, queue) = mpsc::channel();
        let (sender, results) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("chat-archive".into())
            .spawn(move || {
                for (id, archived) in queue {
                    let result = index.set_archived(id, archived);
                    // Keep writing even if nobody waits for the answer.
                    let _ = sender.send(result.map_err(|error| format!("{error:#}")));
                }
            })
            .context("cannot start the chat archive thread")?;
        Ok(Self {
            jobs: Some(jobs),
            results,
            thread: Some(thread),
        })
    }
}

impl Drop for ArchiveWriter {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn mark(set: &mut BTreeSet<ConversationId>, id: ConversationId, present: bool) {
    if present {
        set.insert(id);
    } else {
        set.remove(&id);
    }
}

impl Controller {
    pub fn from_environment() -> anyhow::Result<Self> {
        let state = paths::state_dir(&paths::process_environment)?;
        let client =
            Client::from_environment()?.with_response_timeout(std::time::Duration::from_secs(30));
        Self::new(
            client,
            Index::new(state.join(INDEX_NAME)),
            std::env::var_os(RUN_PATH),
        )
    }

    pub fn new(
        transport: impl Transport,
        index: Index,
        run_path: Option<OsString>,
    ) -> anyhow::Result<Self> {
        let (known, index, mut error) = match index.load() {
            Ok(known) => (known, Some(index), None),
            Err(error) => (Vec::new(), None, Some(format!("{error:#}"))),
        };
        let mut archived = BTreeSet::new();
        let mut archive = None;
        if let Some(index) = &index {
            match index.load_archived() {
                Ok(ids) => archived.extend(ids),
                Err(failure) => error = Some(format!("{failure:#}")),
            }
            archive = Some(ArchiveWriter::start(index.clone())?);
        }
        let mut model = Model::new(known);
        if let Some(index) = &index {
            model.lifted = index.transfer()?;
        }
        let mut drafts = None;
        if let Some(index) = &index {
            let (recovered, failure) = Drafts::recover(index.clone(), &mut model)?;
            drafts = Some(recovered);
            error = failure.or(error);
        }
        let mut profiles = Profiles::default();
        if let Some(index) = &index {
            match bots::load(index) {
                Ok(loaded) => profiles = loaded,
                Err(failure) => error = error.or(Some(format!("{failure:#}"))),
            }
        }
        let mut controller = Self {
            bots: profiles,
            bots_revision: 1,
            drafts,
            draft_error: None,
            draft_warned: false,
            queue_warned: false,
            starts: Vec::new(),
            tail_only: false,
            streamed: Vec::new(),
            pending_frames: Vec::new(),
            stored: archived.clone(),
            archived,
            writes: VecDeque::new(),
            archive,
            saved: model.conversation_ids().len(),
            model,
            worker: Worker::start(transport)?,
            index,
            dashboard: Dashboard::load(run_path.clone()),
            run_path,
            error,
            files: Files::new("."),
            projects: Registry::default(),
        };
        controller.open_default_project();
        controller.avoid_archived_selection();
        Ok(controller)
    }

    /// Where this desktop's state is kept, unless the chat list was unreadable.
    pub(crate) fn index(&self) -> Option<&Index> {
        self.index.as_ref()
    }

    /// Chats hidden from the sidebar.
    pub fn archived(&self) -> &BTreeSet<ConversationId> {
        &self.archived
    }

    /// Hides or restores a chat on this desktop. The daemon, the selection and
    /// the chat's draft are untouched. The change shows at once and is undone
    /// if it cannot be written.
    pub fn set_archived(&mut self, id: ConversationId, archived: bool) {
        if self.model.conversation(id).is_none() || self.archived.contains(&id) == archived {
            return;
        }
        // Bound optimistic state and queued writes if storage falls behind.
        if self.writes.len() >= 64 {
            self.error = Some("Archive busy. Try again after changes are saved.".into());
            return;
        }
        let queued = self
            .archive
            .as_ref()
            .and_then(|writer| writer.jobs.as_ref())
            .is_some_and(|jobs| jobs.send((id, archived)).is_ok());
        if queued {
            self.error = None;
            self.writes.push_back((id, archived));
            mark(&mut self.archived, id, archived);
        } else {
            self.error = Some("cannot save the chat archive".into());
        }
    }

    /// Waits for queued archive writes, for use when closing. Returns whether
    /// all of them succeeded.
    pub fn flush_archive(&mut self) -> bool {
        let mut saved = true;
        while !self.writes.is_empty() {
            let result = match &self.archive {
                Some(writer) => writer.results.recv().map_err(|error| error.to_string()),
                None => return false,
            };
            saved &= self.finish_write(result.and_then(|result| result));
        }
        saved
    }

    fn finish_write(&mut self, result: Result<(), String>) -> bool {
        let Some((id, archived)) = self.writes.pop_front() else {
            return true;
        };
        match result {
            Ok(()) => {
                mark(&mut self.stored, id, archived);
                true
            }
            Err(error) => {
                self.error = Some(error);
                // A later change to the same chat still decides what is shown.
                if !self.writes.iter().any(|(other, _)| *other == id) {
                    let stored = self.stored.contains(&id);
                    mark(&mut self.archived, id, stored);
                }
                false
            }
        }
    }

    /// Moves a selection made by default, not by the user, off an archived chat.
    /// It stays if every chat is archived.
    fn avoid_archived_selection(&mut self) {
        let selected = self.model.selected();
        if !selected.is_some_and(|id| self.archived.contains(&id)) {
            return;
        }
        let ids = self.model.conversation_ids();
        if let Some(id) = ids.iter().rev().find(|id| !self.archived.contains(id)) {
            let id = *id;
            let screen = self.model.screen;
            // Take it from its pane, so that the archived chat does not move there.
            self.model.close_beside(id);
            self.model.open(id);
            self.model.screen = screen;
        }
    }

    /// Browses `root` in the Files view instead of the current directory.
    pub fn with_project(mut self, root: impl Into<PathBuf>) -> Self {
        self.files = Files::new(root);
        self
    }

    /// Loads the project list and points Files at its default, if it can.
    fn open_default_project(&mut self) {
        let Some(index) = &self.index else { return };
        let failure = match projects::load(index) {
            Ok(registry) => {
                self.projects = registry;
                let Some(project) = self.projects.default_project() else {
                    return;
                };
                match projects::check_root(&project.root) {
                    Ok(root) => {
                        self.files = Files::new(root);
                        return;
                    }
                    Err(error) => format!(
                        "Default project {} cannot be opened: {error:#}",
                        project.name
                    ),
                }
            }
            Err(error) => format!("{error:#}"),
        };
        self.error.get_or_insert(failure);
    }

    pub fn projects(&self) -> &Registry {
        &self.projects
    }

    /// Changes the project list, in memory alone without a readable chat list.
    pub fn change_projects<T>(
        &mut self,
        edit: impl FnOnce(&mut Registry) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let (registry, value) = match &self.index {
            Some(index) => projects::persist(index, edit)?,
            None => {
                let mut registry = self.projects.clone();
                let value = edit(&mut registry)?;
                (registry, value)
            }
        };
        self.projects = registry;
        Ok(value)
    }

    pub fn bots(&self) -> &[Bot] {
        &self.bots.bots
    }

    /// Inserts a bot with ID zero, or changes a saved one, and returns its ID.
    /// The home and chats of `bot` are ignored; saved ones are kept.
    pub fn save_bot(&mut self, bot: Bot) -> anyhow::Result<u64> {
        self.change_bots(|profiles| profiles.put(bot))
    }

    /// Removes the profile only. Its chats stay.
    pub fn delete_bot(&mut self, id: u64) -> anyhow::Result<()> {
        self.change_bots(|profiles| profiles.remove(id))
    }

    /// Shows the home chat of a bot, making it first if there is none. A new one
    /// has the bot's guidance in its draft. Nothing is sent.
    pub fn open_bot(&mut self, id: u64) -> anyhow::Result<()> {
        let index = self.index.as_ref().context("there is no chat list")?;
        let saved = bots::load(index)?;
        if saved.bots != self.bots.bots {
            self.bots = saved;
            self.bots_revision = self.bots_revision.wrapping_add(1);
        }
        let home = self.bots.get(id)?.home;
        match home {
            Some(home) => {
                self.open(home);
                Ok(())
            }
            None => self.start_bot_chat(id, None),
        }
    }

    /// Makes another chat for a bot, with its guidance in the draft. Nothing is
    /// sent.
    pub fn new_bot_chat(&mut self, id: u64, title: &str) -> anyhow::Result<()> {
        let title = title.trim();
        anyhow::ensure!(!title.is_empty(), "a chat needs a title");
        self.start_bot_chat(id, Some(title))
    }

    fn change_bots<T>(
        &mut self,
        edit: impl FnOnce(&mut Profiles) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let index = self.index.as_ref().context("there is no chat list")?;
        let (profiles, value) = bots::change(index, edit)?;
        self.bots = profiles;
        self.bots_revision = self.bots_revision.wrapping_add(1);
        Ok(value)
    }

    /// Makes the home chat if there is no `title`.
    fn start_bot_chat(&mut self, id: u64, title: Option<&str>) -> anyhow::Result<()> {
        let command = request::new_command_id()?;
        let chat = request::created_conversation(command)?;
        // Record who owns the chat before the daemon can create it.
        let (existing, bot) = self.change_bots(|profiles| {
            let existing = profiles.link(id, chat, title.is_none())?;
            Ok((existing, profiles.get(id)?.clone()))
        })?;
        // Another window made the home first.
        if let Some(home) = existing {
            self.open(home);
            return Ok(());
        }
        let title = title.unwrap_or(&bot.name);
        let job = self.model.create_with_choice(command, title, &bot.choice)?;
        self.error = None;
        if let Some(guidance) = bot.guidance() {
            self.set_draft_for(chat, guidance);
        }
        self.save();
        self.dispatch(job);
        Ok(())
    }

    /// The listed project that is open, and the agent and model last picked
    /// for a new chat in it.
    pub fn new_chat_choice(&self) -> anyhow::Result<(Option<u64>, Choice)> {
        let root = self.files.root().canonicalize().ok();
        let project = self
            .projects
            .projects
            .iter()
            .find(|project| Some(&project.root) == root.as_ref())
            .map(|project| project.id);
        let index = self.index.as_ref().context("there is no chat list")?;
        Ok((project, new_chat::load(index, project)?))
    }

    /// Keeps `choice` for new chats in `project`. A failure is reported by
    /// [`Self::error`].
    pub fn remember_new_chat(&mut self, project: Option<u64>, choice: Choice) {
        let saved = self
            .index
            .as_ref()
            .context("there is no chat list")
            .and_then(|index| new_chat::save(index, project, choice));
        if let Err(error) = saved {
            self.error = Some(format!("{error:#}"));
        }
    }

    /// Points Files at another folder. Nothing changes if the folder cannot be
    /// opened or the editor holds anything not on disk. Returns whether the
    /// folder is a different one.
    pub fn switch_project(&mut self, root: &Path) -> anyhow::Result<bool> {
        let root = projects::check_root(root)?;
        if self
            .files
            .root()
            .canonicalize()
            .is_ok_and(|now| now == root)
        {
            return Ok(false);
        }
        anyhow::ensure!(
            !self.files.dirty() && !self.files.saving() && !self.files.conflicted(),
            "Save or reload the open file in Files before switching projects."
        );
        let mut files = Files::new(root);
        files.set_autosave(self.files.autosave());
        files.set_hide_dotfiles(self.files.hide_dotfiles());
        self.files = files;
        if self.model.screen == Screen::Files {
            self.files.start();
        }
        Ok(true)
    }

    pub fn files(&self) -> &Files {
        &self.files
    }

    pub fn files_mut(&mut self) -> &mut Files {
        &mut self.files
    }

    pub fn model(&self) -> &Model {
        &self.model
    }

    pub fn dashboard(&self) -> &Dashboard {
        &self.dashboard
    }

    /// The latest local failure, for a banner.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn show(&mut self, screen: Screen) {
        self.model.screen = screen;
        if screen == Screen::Files {
            self.files.start();
        }
    }

    pub fn open(&mut self, conversation: ConversationId) {
        self.model.open(conversation);
        self.save();
    }

    pub fn deselect(&mut self) {
        self.model.deselect();
    }

    /// Shows a chat in a pane beside the selected one.
    pub fn open_beside(&mut self, conversation: ConversationId) {
        self.model.open_beside(conversation);
    }

    pub fn close_beside(&mut self, conversation: ConversationId) {
        self.model.close_beside(conversation);
    }

    pub fn set_draft_for(&mut self, conversation: ConversationId, text: impl Into<String>) {
        self.model.set_draft_for(conversation, text);
        self.note_draft(conversation);
    }

    fn note_draft(&mut self, id: ConversationId) {
        // A changed or discarded draft is no longer the prompt to send.
        if !self.starts.is_empty() {
            let chat = self.model.conversation(id);
            self.starts.retain(|start| {
                start.id != id
                    || chat.is_some_and(|c| c.draft() == start.text && c.attached().is_empty())
            });
        }
        if let Some(drafts) = &mut self.drafts {
            drafts.note(&self.model, id);
        }
    }

    fn note_selected_draft(&mut self) {
        if let Some(id) = self.model.selected() {
            self.note_draft(id);
        }
    }

    /// Writes unsent drafts now, for use when closing. Returns `false` once for
    /// a failure, so that it can be read, and `true` if asked again.
    pub fn flush_drafts(&mut self) -> bool {
        let Some(drafts) = &self.drafts else {
            return true;
        };
        let result = drafts.flush();
        // This result covers any still waiting.
        while drafts.finished().is_some() {}
        let failed = result.is_err();
        self.finish_draft_write(result);
        !failed || std::mem::replace(&mut self.draft_warned, true)
    }

    /// Returns whether the banner changed.
    fn finish_draft_write(&mut self, result: Result<(), String>) -> bool {
        match result {
            Ok(()) => {
                self.draft_warned = false;
                let shown = self.draft_error.take();
                let clear = shown.is_some() && self.error == shown;
                if clear {
                    self.error = None;
                }
                clear
            }
            Err(error) => {
                let changed = self.error.as_ref() != Some(&error);
                self.draft_error = Some(error.clone());
                self.error = Some(error);
                changed
            }
        }
    }

    /// Sends the draft of any chat, or queues it behind a running turn. Does
    /// nothing while it can do neither.
    pub fn send_to(&mut self, target: ConversationId) {
        if self.enqueue(target) {
            return;
        }
        if self
            .model
            .conversation(target)
            .is_some_and(|chat| chat.can_send())
        {
            self.submit(|model, command| model.send_to(target, command));
        }
    }

    fn enqueue(&mut self, target: ConversationId) -> bool {
        let queued = self.model.enqueue(target);
        if queued {
            self.queue_warned = false;
            self.note_draft(target);
        }
        queued
    }

    pub fn remove_queued(&mut self, target: ConversationId, message: u64) {
        if let Some(queue) = self.model.queue_mut(target) {
            queue.remove(message);
            self.note_draft(target);
        }
    }

    pub fn edit_queued(&mut self, target: ConversationId, message: u64) {
        self.model.edit_queued(target, message);
    }

    /// Keeps the text of the open edit, so that rebuilding views keeps it.
    pub fn set_queued_edit(&mut self, target: ConversationId, body: impl Into<String>) {
        if let Some(queue) = self.model.queue_mut(target) {
            queue.set_edit(body);
        }
    }

    pub fn save_queued(&mut self, target: ConversationId) {
        self.model.save_queued(target);
        self.note_draft(target);
    }

    pub fn cancel_queued_edit(&mut self, target: ConversationId) {
        if let Some(queue) = self.model.queue_mut(target) {
            queue.cancel_edit();
        }
    }

    pub fn resume_queue(&mut self, target: ConversationId) {
        self.model.resume_queue(target);
    }

    /// When draft storage is unavailable, returns `false` once while any wait, so
    /// that closing can warn, and `true` if asked again.
    pub fn confirm_queue_loss(&mut self) -> bool {
        if self.drafts.is_some() {
            return true;
        }
        let model = &self.model;
        let waiting = model.conversation_ids().iter().any(|id| {
            model
                .conversation(*id)
                .is_some_and(|chat| !chat.queue().items().is_empty())
        });
        if !waiting || std::mem::replace(&mut self.queue_warned, true) {
            return true;
        }
        self.error = Some("Queued messages are not saved. Close again to discard them.".into());
        false
    }

    pub fn retry_chat(&mut self, target: ConversationId) {
        if let Some(job) = self.model.retry_chat(target) {
            self.dispatch(job);
        }
    }

    pub fn set_draft(&mut self, text: impl Into<String>) {
        self.model.set_draft(text);
        self.note_selected_draft();
    }

    /// The chats a picker offers for `target`. Archived ones are left out.
    pub fn attachable(&self, target: ConversationId) -> Vec<Reference> {
        let mut found = self.model.attachable(target);
        found.retain(|r| !self.archived.contains(&r.id));
        found
    }

    pub fn attach(&mut self, target: ConversationId, id: ConversationId) {
        self.model.attach(target, id);
        self.note_draft(target);
    }

    pub fn detach(&mut self, target: ConversationId, id: ConversationId) {
        self.model.detach(target, id);
        self.note_draft(target);
    }

    pub fn restore_draft(&mut self, text: &str) {
        self.model.restore_draft(text);
        self.note_selected_draft();
    }

    pub fn create_with_choice(&mut self, title: &str, choice: &Choice) {
        self.submit(|model, command| model.create_with_choice(command, title, choice));
    }

    /// Quick creation uses the same saved project choice as the dialog. An
    /// unreadable preference must not silently route a prompt to another agent.
    pub fn create(&mut self, title: &str) {
        match self.new_chat_choice() {
            Ok((_, choice)) => self.create_with_choice(title, &choice),
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    /// Makes a chat for a first prompt with the saved choice for the open
    /// project, keeps `text` as its draft, and sends it once the daemon reports
    /// the chat. Editing that draft, or a rejected or unconfirmed creation,
    /// cancels the sending; the draft stays.
    ///
    /// Returns `true` if the prompt is staged. Returns `false` for blank text, a
    /// repeat of a prompt still waiting (its chat is shown), or a failure
    /// reported by [`Self::error`]; the caller then keeps its text.
    pub fn start_prompt(&mut self, text: String) -> bool {
        if text.trim().is_empty() {
            return false;
        }
        let (project, choice) = match self.new_chat_choice() {
            Ok(found) => found,
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                return false;
            }
        };
        let same = self.starts.iter().position(|start| {
            start.text == text && start.project == project && start.choice == choice
        });
        if let Some(at) = same {
            let id = self.starts[at].id;
            if !self.starts[at].failed {
                self.open(id);
                return false;
            }
            // Ask again with the same command, so that no second chat is made.
            if let Some(job) = self.model.retry_chat(id) {
                self.starts[at].failed = false;
                self.error = None;
                self.open(id);
                self.dispatch(job);
                return true;
            }
            self.starts.remove(at);
        }
        if self.starts.len() >= MAX_STARTS {
            let Some(at) = self.starts.iter().position(|start| start.failed) else {
                self.error = Some("Too many new chats are waiting for the daemon.".into());
                return false;
            };
            self.starts.remove(at);
        }
        let job = request::new_command_id().and_then(|command| {
            self.model
                .create_with_choice(command, &prompt_title(&text), &choice)
        });
        let job = match job {
            Ok(job) => job,
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                return false;
            }
        };
        let Some(id) = self.model.selected() else {
            return false;
        };
        self.error = None;
        // Record the chat and its prompt before the daemon can create it.
        self.save();
        self.set_draft_for(id, text.as_str());
        self.starts.push(Start {
            id,
            text,
            project,
            choice,
            failed: false,
            asking: false,
        });
        self.dispatch(job);
        true
    }

    /// Sends the first prompts whose chats now exist. Returns whether anything
    /// shown changed.
    fn advance_starts(&mut self) -> bool {
        let mut changed = false;
        let mut at = 0;
        while at < self.starts.len() {
            let start = &mut self.starts[at];
            let id = start.id;
            let Some(chat) = self.model.conversation(id) else {
                self.starts.remove(at);
                continue;
            };
            if start.failed {
                // Retried by hand and created. Sending is up to the user now.
                if chat.title().is_some() && chat.submission_error().is_none() && !chat.is_sending()
                {
                    self.starts.remove(at);
                } else {
                    at += 1;
                }
                continue;
            }
            if let Some(error) = chat.submission_error() {
                start.failed = true;
                self.error = Some(format!(
                    "The chat was not confirmed, so your prompt was not sent: {error}"
                ));
                changed = true;
            } else if chat.can_send() {
                self.starts.remove(at);
                changed = true;
                let job =
                    request::new_command_id().and_then(|command| self.model.send_to(id, command));
                match job {
                    Ok(job) => self.dispatch(job),
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
                continue;
            } else if !start.asking
                && chat.title().is_none()
                && chat.loaded()
                && !chat.is_sending()
                && self.model.selected() != Some(id)
                && !self.model.beside().contains(&id)
            {
                // The model no longer follows a loaded chat that is not shown.
                start.asking = true;
                let after = rexcode_protocol::Sequence(chat.through());
                self.dispatch(Job::Poll {
                    conversation: id,
                    after,
                });
            }
            at += 1;
        }
        changed
    }

    pub fn move_draft(&mut self) {
        let Some(chat) = self
            .model
            .selected()
            .and_then(|id| self.model.conversation(id))
        else {
            return;
        };
        if chat.is_sending() {
            return;
        }
        if !self.model.can_insert() {
            self.error = Some("Cannot insert a self-reference or more than eight chats. Your draft is still available.".into());
            return;
        }
        let new = if self.model.lifted.is_some() {
            None
        } else if chat.draft().trim().is_empty() && chat.attached().is_empty() {
            return;
        } else {
            Some(compose_message(chat.draft(), chat.attached()))
        };
        let Some(index) = &self.index else { return };
        if let Err(error) = index.change_transfer(self.model.lifted.as_deref(), new.as_deref()) {
            self.error = Some(error.to_string());
            if let Ok(text) = index.transfer() {
                self.model.lifted = text;
            }
            return;
        }
        self.error = None;
        let inserting = self.model.lifted.is_some();
        self.model.move_draft();
        self.note_selected_draft();
        // The transfer slot is gone, so do not wait to save its words.
        if inserting {
            self.flush_drafts();
        }
    }

    pub fn send(&mut self) {
        if let Some(id) = self.model.selected()
            && self.enqueue(id)
        {
            return;
        }
        self.submit(Model::send);
    }

    pub fn interrupt(&mut self) {
        self.submit(Model::interrupt);
    }

    pub fn interrupt_chat(&mut self, target: ConversationId) {
        if self
            .model
            .conversation(target)
            .is_some_and(|chat| chat.can_interrupt())
        {
            self.submit(|model, command| model.interrupt_chat(target, command));
        }
    }

    pub fn retry(&mut self) {
        if let Some(job) = self.model.retry() {
            self.dispatch(job);
        }
    }

    pub fn discard(&mut self) {
        if let Some(id) = self.model.selected() {
            self.discard_chat(id);
        }
    }

    pub fn discard_chat(&mut self, id: ConversationId) {
        let selected = self.model.selected() == Some(id);
        let known = self.model.conversation(id).is_some();
        self.model.discard_chat(id);
        self.note_draft(id);
        if known && self.model.conversation(id).is_none() {
            self.saved = self.saved.min(self.model.conversation_ids().len());
            if selected {
                self.avoid_archived_selection();
            }
            if let Some(index) = &self.index
                && let Err(error) = index.remove(id)
            {
                self.error = Some(format!("{error:#}"));
            }
            let owned = self
                .bots()
                .iter()
                .any(|bot| bot.home == Some(id) || bot.chats.contains(&id));
            if owned
                && let Err(error) = self.change_bots(|profiles| {
                    profiles.forget(id);
                    Ok(())
                })
            {
                self.error = Some(format!("{error:#}"));
            }
        }
    }

    pub fn reload_dashboard(&mut self) {
        self.dashboard = Dashboard::load(self.run_path.clone());
    }

    /// Apply all daemon events immediately. Only the display of a large
    /// growing reply can wait, for at most three scheduler intervals.
    /// A completed turn or any non-delta change flushes the complete model.
    pub(crate) fn tick_display(&mut self, tick: u32) -> bool {
        let changed = self.tick();
        if self.streamed().is_none() {
            self.pending_frames.clear();
            return changed;
        }
        let model = &self.model;
        batch_frames(tick, &mut self.streamed, &mut self.pending_frames, |id| {
            model
                .conversation(id)
                .and_then(|c| c.tail())
                .is_some_and(|m| m.text.len() >= 64 * 1024)
        });
        !self.streamed.is_empty()
    }

    /// Applies finished requests and starts due subscriptions. Returns whether
    /// anything arrived, though it may not have changed what is shown.
    pub fn tick(&mut self) -> bool {
        let mut received = self.files.tick();
        self.tail_only = !received;
        self.streamed.clear();
        while let Some(update) = self.worker.try_update() {
            if let crate::worker::Update::Polled {
                conversation,
                result:
                    Ok(rexcode_protocol::Response::Replay(rexcode_protocol::Replay::Events(events))),
            } = &update
            {
                let chat = self.model.conversation(*conversation);
                if !chat.is_some_and(|c| c.loaded() && c.sync_error().is_none()) {
                    self.tail_only = false;
                    received = true;
                } else if !events.is_empty() {
                    received = true;
                    let streams = chat.and_then(|c| c.tail()).is_some_and(|tail| {
                        events.iter().all(|e| {
                            matches!(&e.event, rexcode_protocol::Event::AssistantDelta { message_id, .. } if *message_id == tail.id)
                        })
                    });
                    if streams {
                        self.streamed.push(*conversation);
                    } else {
                        self.tail_only = false;
                    }
                }
            } else {
                self.tail_only = false;
                received = true;
            }
            if let crate::worker::Update::Polled { conversation, .. } = &update
                && let Some(start) = self.starts.iter_mut().find(|s| s.id == *conversation)
            {
                start.asking = false;
            }
            // A receipt clears the draft that was sent.
            let submitted = match &update {
                crate::worker::Update::Submitted { conversation, .. } => Some(*conversation),
                crate::worker::Update::Polled { conversation, .. } => self
                    .model
                    .conversation(*conversation)
                    .filter(|chat| chat.awaiting_queued_receipt())
                    .map(|_| *conversation),
            };
            self.model.apply(update);
            if let Some(id) = submitted {
                self.note_draft(id);
            }
        }
        while let Some(result) = self.drafts.as_ref().and_then(Drafts::finished) {
            if self.finish_draft_write(result) {
                self.tail_only = false;
                received = true;
            }
        }
        while let Some(result) = self
            .archive
            .as_ref()
            .and_then(|writer| writer.results.try_recv().ok())
        {
            // Only a failure changes what is shown.
            if !self.finish_write(result) {
                self.tail_only = false;
                received = true;
            }
        }
        for id in self.model.deliverable() {
            // The queue and transcript both change.
            self.tail_only = false;
            received = true;
            match request::new_command_id().and_then(|command| self.model.deliver(id, command)) {
                Ok(job) => {
                    self.dispatch(job);
                    self.note_draft(id);
                }
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        for job in self.model.polls() {
            self.dispatch(job);
        }
        // After the polls, so that a chat the model follows is not asked twice.
        if !self.starts.is_empty() && self.advance_starts() {
            self.tail_only = false;
            received = true;
        }
        received
    }

    /// The chats whose final message grew, if the last tick changed nothing
    /// else. `None` asks for everything to be published again.
    pub(crate) fn streamed(&self) -> Option<&[ConversationId]> {
        let healthy = |id: &ConversationId| {
            self.model
                .conversation(*id)
                .is_some_and(|chat| chat.sync_error().is_none())
        };
        (self.tail_only && self.streamed.iter().all(healthy)).then_some(self.streamed.as_slice())
    }

    fn submit(&mut self, action: impl FnOnce(&mut Model, CommandId) -> anyhow::Result<Job>) {
        let job = request::new_command_id().and_then(|command| action(&mut self.model, command));
        match job {
            Ok(job) => {
                self.error = None;
                // Record a new chat before the daemon can create it.
                self.save();
                self.dispatch(job);
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn dispatch(&mut self, job: Job) {
        if let Err(error) = self.worker.dispatch(job) {
            self.error = Some(format!("{error:#}"));
        }
    }

    fn save(&mut self) {
        let ids = self.model.conversation_ids();
        if ids.len() == self.saved {
            return;
        }
        if let Some(index) = &self.index {
            match index.save(&ids[self.saved..]) {
                Ok(()) => self.saved = ids.len(),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
    }
}

/// Keep IDs alone between frames. The latest text is always in the model.
fn batch_frames(
    tick: u32,
    ready: &mut Vec<ConversationId>,
    pending: &mut Vec<ConversationId>,
    large: impl Fn(ConversationId) -> bool,
) {
    if tick.is_multiple_of(4) {
        for id in pending.drain(..) {
            if !ready.contains(&id) {
                ready.push(id);
            }
        }
    } else {
        ready.retain(|id| {
            if !large(*id) {
                return true;
            }
            if !pending.contains(id) {
                pending.push(*id);
            }
            false
        });
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    #[test]
    fn a_quiet_stream_flushes_without_delaying_short_replies() {
        let big = ConversationId::new(std::num::NonZeroU128::MIN);
        let small = ConversationId::new(std::num::NonZeroU128::MAX);
        let mut pending = Vec::new();
        for tick in 1..=3 {
            let mut ready = vec![big, small];
            batch_frames(tick, &mut ready, &mut pending, |id| id == big);
            assert_eq!(ready, [small]);
            assert_eq!(pending, [big]);
        }
        let mut ready = Vec::new();
        batch_frames(4, &mut ready, &mut pending, |_| true);
        assert_eq!(ready, [big]);
        assert!(pending.is_empty());
    }
}
