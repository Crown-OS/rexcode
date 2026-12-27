//! Connects the model to the daemon worker and the chat list.

use std::ffi::OsString;
use std::path::PathBuf;

use rexcode_cli::{Client, paths, request};
use rexcode_protocol::{CommandId, ConversationId};

use crate::files::Files;
use crate::index::Index;
use crate::model::{Model, Screen};
use crate::tasks::{Dashboard, RUN_PATH};
use crate::worker::{Job, Transport, Worker};

const INDEX_NAME: &str = "ui-conversations.json";

pub struct Controller {
    model: Model,
    worker: Worker,
    /// `None` if the list could not be read, so that it is never overwritten.
    index: Option<Index>,
    saved: usize,
    tail_only: bool,
    run_path: Option<OsString>,
    dashboard: Dashboard,
    error: Option<String>,
    files: Files,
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
        let (known, index, error) = match index.load() {
            Ok(known) => (known, Some(index), None),
            Err(error) => (Vec::new(), None, Some(format!("{error:#}"))),
        };
        let mut model = Model::new(known);
        if let Some(index) = &index {
            model.lifted = index.transfer()?;
        }
        Ok(Self {
            tail_only: false,
            saved: model.conversation_ids().len(),
            model,
            worker: Worker::start(transport)?,
            index,
            dashboard: Dashboard::load(run_path.clone()),
            run_path,
            error,
            files: Files::new("."),
        })
    }

    /// Browses `root` in the Files view instead of the current directory.
    pub fn with_project(mut self, root: impl Into<PathBuf>) -> Self {
        self.files = Files::new(root);
        self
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

    pub fn set_draft(&mut self, text: impl Into<String>) {
        self.model.set_draft(text);
    }

    pub fn create(&mut self, title: &str) {
        self.submit(|model, command| model.create(command, title));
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
        let new = if self.model.lifted.is_some() {
            None
        } else if chat.draft().trim().is_empty() {
            return;
        } else {
            Some(chat.draft())
        };
        let Some(index) = &self.index else { return };
        if let Err(error) = index.change_transfer(self.model.lifted.as_deref(), new) {
            self.error = Some(error.to_string());
            if let Ok(text) = index.transfer() {
                self.model.lifted = text;
            }
            return;
        }
        self.error = None;
        self.model.move_draft();
    }

    pub fn send(&mut self) {
        self.submit(Model::send);
    }

    pub fn interrupt(&mut self) {
        self.submit(Model::interrupt);
    }

    pub fn retry(&mut self) {
        if let Some(job) = self.model.retry() {
            self.dispatch(job);
        }
    }

    pub fn discard(&mut self) {
        let selected = self.model.selected();
        self.model.discard();
        if let Some(id) = selected
            && self.model.conversation(id).is_none()
        {
            self.saved = self.saved.min(self.model.conversation_ids().len());
            if let Some(index) = &self.index
                && let Err(error) = index.remove(id)
            {
                self.error = Some(format!("{error:#}"));
            }
        }
    }

    pub fn reload_dashboard(&mut self) {
        self.dashboard = Dashboard::load(self.run_path.clone());
    }

    /// Applies finished requests and starts due subscriptions. Returns whether
    /// anything arrived, though it may not have changed what is shown.
    pub fn tick(&mut self) -> bool {
        let mut received = self.files.tick();
        self.tail_only = !received && self.model.screen == Screen::Chats;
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
                    self.tail_only &= Some(*conversation) == self.model.selected()
                        && chat.and_then(|c| c.tail()).is_some_and(|tail|
                            events.iter().all(|e| matches!(&e.event, rexcode_protocol::Event::AssistantDelta {message_id,..} if *message_id == tail.id)));
                }
            } else {
                self.tail_only = false;
                received = true;
            }
            self.model.apply(update);
        }
        for job in self.model.polls() {
            self.dispatch(job);
        }
        received
    }

    pub(crate) fn streamed_tail(&self) -> Option<&rexcode_protocol::Message> {
        if !self.tail_only {
            return None;
        }
        let chat = self.model.conversation(self.model.selected()?)?;
        if chat.sync_error().is_some() {
            return None;
        }
        chat.tail()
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
