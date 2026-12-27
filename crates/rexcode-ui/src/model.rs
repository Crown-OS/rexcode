//! Application state. It performs no I/O; actions return the [`Job`] to run.

use std::collections::BTreeMap;

use anyhow::{Context, ensure};
use rexcode_cli::request;
use rexcode_protocol::{
    Command, CommandEnvelope, CommandId, ConversationId, ConversationState, Event, EventEnvelope,
    MessageId, Outcome, PROTOCOL_VERSION, Replay, Request, Response,
};

use crate::worker::{Job, Update};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Dashboard,
    Chats,
    Files,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Author {
    User,
    Assistant,
}

/// One transcript entry for a variable-height list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row<'a> {
    /// `id` stays the same while a reply streams, so it can anchor scrolling.
    Message {
        id: MessageId,
        author: Author,
        text: &'a str,
    },
    /// A command that did not succeed. `unsent` is text the daemon never added
    /// to the transcript.
    Notice {
        command: CommandId,
        outcome: &'a Outcome,
        unsent: Option<&'a str>,
    },
}

#[derive(Debug)]
struct Notice {
    command: CommandId,
    outcome: Outcome,
    unsent: Option<String>,
    /// Number of messages shown above this notice.
    position: usize,
}

#[derive(Debug)]
struct Running {
    // The wire format has no timestamps. On reconnect, count from observation.
    observed: std::time::Instant,
    /// Set until the daemon appends the message to the transcript.
    unsent: Option<(MessageId, String)>,
}

/// A submission without a receipt. Retrying reuses the request unchanged.
#[derive(Debug)]
struct Pending {
    request: Request,
    error: Option<String>,
}

#[derive(Debug)]
pub struct Conversation {
    state: ConversationState,
    draft: String,
    pending: Option<Pending>,
    running: BTreeMap<CommandId, Running>,
    notices: Vec<Notice>,
    polling: bool,
    loaded: bool,
    sync_error: Option<String>,
}

impl Conversation {
    fn new(id: ConversationId) -> Self {
        Self {
            state: ConversationState::new(id),
            draft: String::new(),
            pending: None,
            running: BTreeMap::new(),
            notices: Vec::new(),
            polling: false,
            loaded: false,
            sync_error: None,
        }
    }

    /// `None` until the daemon has reported the conversation.
    pub fn title(&self) -> Option<&str> {
        self.state.title()
    }

    pub(crate) fn tail(&self) -> Option<&rexcode_protocol::Message> {
        self.state.messages().last()
    }

    pub fn draft(&self) -> &str {
        &self.draft
    }

    /// Why the last submission has no receipt, if it failed.
    pub fn submission_error(&self) -> Option<&str> {
        self.pending.as_ref()?.error.as_deref()
    }

    pub fn sync_error(&self) -> Option<&str> {
        self.sync_error.as_deref()
    }

    pub(crate) fn running_seconds(&self) -> Option<u64> {
        self.running
            .first_key_value()
            .map(|(_, turn)| turn.observed.elapsed().as_secs())
    }

    /// The turn that can be interrupted.
    pub fn running_turn(&self) -> Option<CommandId> {
        self.running.keys().next().copied()
    }

    pub fn can_interrupt(&self) -> bool {
        self.pending.is_none() && !self.running.is_empty()
    }

    /// A submission is waiting for its receipt.
    pub fn is_sending(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.error.is_none())
    }

    /// Whether the daemon has answered a subscription.
    pub fn loaded(&self) -> bool {
        self.loaded
    }

    pub fn can_send(&self) -> bool {
        self.title().is_some()
            && self.pending.is_none()
            && self.running.is_empty()
            && !self.draft.trim().is_empty()
    }

    pub fn rows(&self) -> Vec<Row<'_>> {
        let messages = self.state.messages();
        let mut rows = Vec::with_capacity(messages.len() + self.notices.len());
        let mut notices = self.notices.iter().peekable();
        for shown in 0..=messages.len() {
            while let Some(notice) = notices.next_if(|notice| notice.position <= shown) {
                rows.push(Row::Notice {
                    command: notice.command,
                    outcome: &notice.outcome,
                    unsent: notice.unsent.as_deref(),
                });
            }
            if let Some(message) = messages.get(shown) {
                rows.push(Row::Message {
                    id: message.id,
                    author: match message.reply_to {
                        Some(_) => Author::Assistant,
                        None => Author::User,
                    },
                    text: &message.text,
                });
            }
        }
        rows
    }

    fn receive(&mut self, result: Result<Response, String>) {
        let replay = match result {
            Ok(Response::Replay(replay)) => replay,
            Ok(Response::Error(error)) | Err(error) => {
                self.sync_error = Some(error);
                return;
            }
            Ok(Response::Submitted(_)) => {
                self.sync_error = Some("unexpected response to a subscription".into());
                return;
            }
        };
        if matches!(&replay,Replay::Events(events) if events.is_empty()) {
            self.loaded = true;
            self.sync_error = None;
            return;
        }
        let before = self.state.messages().len();
        if let Err(error) = self.state.resume(&replay) {
            self.sync_error = Some(error.to_string());
            return;
        }
        self.sync_error = None;
        self.loaded = true;
        let (events, shown) = match &replay {
            Replay::Events(events) => (events, before),
            Replay::Snapshot { snapshot, events } => {
                // Commands finished inside the snapshot report no events.
                let state = &self.state;
                self.running.retain(|id, _| {
                    state
                        .command(*id)
                        .is_some_and(|record| record.outcome.is_none())
                });
                (events, snapshot.state.messages().len())
            }
        };
        self.observe(events, shown);
    }

    /// Tracks turns and their outcomes from newly applied events. `shown` is the
    /// number of messages that preceded them, used to place notices in order.
    fn observe(&mut self, events: &[EventEnvelope], mut shown: usize) {
        for envelope in events {
            if let Event::MessageAppended { message_id, .. }
            | Event::AssistantDelta { message_id, .. } = &envelope.event
            {
                // Messages are only appended, so the final index is stable.
                let messages = self.state.messages();
                if messages.get(shown).is_some_and(|m| m.id == *message_id) {
                    shown += 1;
                }
            }
            match &envelope.event {
                Event::CommandAccepted {
                    command_id,
                    command:
                        Command::SendMessage { message_id, text }
                        | Command::ContinueFork {
                            message_id, text, ..
                        },
                } => {
                    let unsent = Some((*message_id, text.clone()));
                    self.running.insert(
                        *command_id,
                        Running {
                            unsent,
                            observed: std::time::Instant::now(),
                        },
                    );
                }
                Event::MessageAppended { message_id, .. } => {
                    for turn in self.running.values_mut() {
                        let _ = turn.unsent.take_if(|(id, _)| id == message_id);
                    }
                }
                Event::OutcomeRecorded {
                    command_id,
                    outcome,
                } => {
                    let turn = self.running.remove(command_id);
                    // A definite outcome may replace an unresolved one.
                    let earlier = self.notices.iter().position(|n| n.command == *command_id);
                    let earlier = earlier.map(|index| self.notices.remove(index));
                    if *outcome == Outcome::Succeeded {
                        continue;
                    }
                    let (position, unsent) = match earlier {
                        Some(notice) => (notice.position, notice.unsent),
                        None => (
                            shown.max(self.notices.last().map_or(0, |n| n.position)),
                            turn.and_then(|turn| turn.unsent).map(|(_, text)| text),
                        ),
                    };
                    self.notices.push(Notice {
                        command: *command_id,
                        outcome: outcome.clone(),
                        unsent,
                        position,
                    });
                    self.notices.sort_by_key(|notice| notice.position);
                }
                _ => {}
            }
        }
    }

    fn submit(&mut self, request: Request) -> Job {
        self.pending = Some(Pending {
            request: request.clone(),
            error: None,
        });
        Job::Submit {
            conversation: self.state.conversation(),
            request,
        }
    }

    fn submitted(&mut self, result: Result<Response, String>) {
        let error = match result {
            Ok(Response::Submitted(_)) => None,
            Ok(Response::Error(error)) | Err(error) => Some(error),
            Ok(Response::Replay(_)) => Some("unexpected response to a command".into()),
        };
        if let Some(error) = error {
            if let Some(pending) = &mut self.pending {
                pending.error = Some(error);
            }
            return;
        }
        let Some(pending) = self.pending.take() else {
            return;
        };
        if let Request::Submit(CommandEnvelope {
            command: Command::SendMessage { text, .. },
            ..
        }) = pending.request
            // Keep anything typed while the message was in flight.
            && self.draft == text
        {
            self.draft.clear();
        }
    }
}

/// The most chats shown at once: the selected one and those beside it.
pub const MAX_PANES: usize = 6;

#[derive(Debug, Default)]
pub struct Model {
    pub screen: Screen,
    /// Chats shown beside the selected one, in pane order. Never holds the
    /// selected chat or the same chat twice.
    beside: Vec<ConversationId>,
    /// In the order they were added.
    order: Vec<ConversationId>,
    pub(crate) lifted: Option<String>,
    conversations: BTreeMap<ConversationId, Conversation>,
    selected: Option<ConversationId>,
}

impl Model {
    pub fn new(known: impl IntoIterator<Item = ConversationId>) -> Self {
        let mut model = Self::default();
        for id in known {
            model.add(id);
        }
        model.selected = model.order.last().copied();
        model
    }

    pub fn conversation_ids(&self) -> &[ConversationId] {
        &self.order
    }

    pub fn conversation(&self, id: ConversationId) -> Option<&Conversation> {
        self.conversations.get(&id)
    }

    pub fn selected(&self) -> Option<ConversationId> {
        self.selected
    }

    pub fn beside(&self) -> &[ConversationId] {
        &self.beside
    }

    /// Adds a pane for a known chat that is not already shown. Returns whether
    /// it was added.
    pub fn open_beside(&mut self, id: ConversationId) -> bool {
        let added = self.conversations.contains_key(&id)
            && self.selected != Some(id)
            && !self.beside.contains(&id)
            && self.beside.len() < MAX_PANES - 1;
        if added {
            self.beside.push(id);
            self.screen = Screen::Chats;
        }
        added
    }

    pub fn close_beside(&mut self, id: ConversationId) {
        self.beside.retain(|other| *other != id);
    }

    /// Shows a conversation in Chats, adding it if it is not yet known. One
    /// from a side pane trades places with the selected chat.
    pub fn open(&mut self, id: ConversationId) {
        self.add(id);
        if let Some(at) = self.beside.iter().position(|other| *other == id) {
            match self.selected {
                Some(previous) => self.beside[at] = previous,
                None => {
                    self.beside.remove(at);
                }
            }
        }
        self.selected = Some(id);
        self.screen = Screen::Chats;
    }

    /// Leaves no chat selected, as when its last tab is closed.
    pub fn deselect(&mut self) {
        self.selected = None;
    }

    pub fn create(&mut self, command: CommandId, title: &str) -> anyhow::Result<Job> {
        let title = title.trim();
        ensure!(!title.is_empty(), "a chat needs a title");
        let id = request::created_conversation(command)?;
        let request = request::create_conversation(command, title.into())?;
        self.open(id);
        let conversation = self.conversations.get_mut(&id).context("unknown chat")?;
        Ok(conversation.submit(request))
    }

    pub fn set_draft(&mut self, text: impl Into<String>) {
        if let Some(conversation) = self.selected_mut() {
            conversation.draft = text.into();
        }
    }

    pub fn set_draft_for(&mut self, id: ConversationId, text: impl Into<String>) {
        if let Some(conversation) = self.conversations.get_mut(&id) {
            conversation.draft = text.into();
        }
    }

    pub fn has_lifted_draft(&self) -> bool {
        self.lifted.is_some()
    }

    /// One transfer slot per window. Never replace an undelivered draft.
    pub fn move_draft(&mut self) {
        let Some(chat) = self.selected.and_then(|id| self.conversations.get_mut(&id)) else {
            return;
        };
        if chat.is_sending() {
            return;
        }
        if let Some(text) = self.lifted.take() {
            if chat.draft.is_empty() {
                chat.draft = text;
            } else {
                chat.draft.reserve(2 + text.len());
                chat.draft.push_str("\n\n");
                chat.draft.push_str(&text);
            }
        } else if !chat.draft.trim().is_empty() {
            self.lifted = Some(std::mem::take(&mut chat.draft));
        }
    }

    /// Sends the selected draft. The draft is kept until a receipt arrives.
    pub fn send(&mut self, command: CommandId) -> anyhow::Result<Job> {
        self.send_to(self.selected.context("no chat is selected")?, command)
    }

    /// [`Self::send`] for any chat, leaving the selection alone.
    pub fn send_to(&mut self, id: ConversationId, command: CommandId) -> anyhow::Result<Job> {
        let conversation = self
            .conversations
            .get_mut(&id)
            .context("chat is no longer available")?;
        ensure!(conversation.can_send(), "the chat cannot send yet");
        let request = request::send_message(command, id, conversation.draft.clone())?;
        Ok(conversation.submit(request))
    }

    pub fn interrupt(&mut self, command: CommandId) -> anyhow::Result<Job> {
        self.interrupt_chat(self.selected.context("no chat is selected")?, command)
    }

    pub fn interrupt_chat(
        &mut self,
        id: ConversationId,
        command: CommandId,
    ) -> anyhow::Result<Job> {
        let conversation = self
            .conversations
            .get_mut(&id)
            .context("chat is no longer available")?;
        ensure!(conversation.pending.is_none(), "a command is still pending");
        let target = conversation.running_turn().context("no turn is running")?;
        let request = Request::Submit(CommandEnvelope {
            version: PROTOCOL_VERSION,
            id: command,
            conversation: conversation.state.conversation(),
            command: Command::Interrupt { target },
        });
        Ok(conversation.submit(request))
    }

    /// Resends the failed submission of the selected chat.
    pub fn retry(&mut self) -> Option<Job> {
        self.retry_chat(self.selected?)
    }

    pub fn retry_chat(&mut self, id: ConversationId) -> Option<Job> {
        let conversation = self.conversations.get_mut(&id)?;
        let pending = conversation.pending.as_ref()?;
        pending.error.as_ref()?;
        let request = pending.request.clone();
        Some(conversation.submit(request))
    }

    /// Gives up on a failed submission. The daemon may still have recorded it.
    pub fn discard(&mut self) {
        if let Some(id) = self.selected {
            self.discard_chat(id);
        }
    }

    pub fn discard_chat(&mut self, id: ConversationId) {
        if let Some(conversation) = self.conversations.get_mut(&id)
            && let Some(pending) = conversation.pending.take_if(|p| p.error.is_some())
            && matches!(
                pending.request,
                Request::Submit(CommandEnvelope {
                    command: Command::CreateConversation { .. },
                    ..
                })
            )
            && conversation.title().is_none()
        {
            self.conversations.remove(&id);
            self.order.retain(|other| *other != id);
            self.close_beside(id);
            if self.selected == Some(id) {
                self.selected = self.order.last().copied();
                if let Some(promoted) = self.selected {
                    self.close_beside(promoted);
                }
            }
        }
    }

    /// Subscriptions due now, at most one in flight per conversation. Only the
    /// shown chats, unloaded chats and running turns are followed.
    pub fn polls(&mut self) -> Vec<Job> {
        let selected = self.selected;
        let beside = &self.beside;
        self.conversations
            .iter_mut()
            .filter(|(id, c)| {
                !c.polling
                    && (selected == Some(**id)
                        || beside.contains(id)
                        || !c.loaded
                        || !c.running.is_empty())
            })
            .map(|(id, conversation)| {
                conversation.polling = true;
                Job::Poll {
                    conversation: *id,
                    after: conversation.state.through(),
                }
            })
            .collect()
    }

    pub fn apply(&mut self, update: Update) {
        match update {
            Update::Submitted {
                conversation,
                result,
            } => {
                if let Some(conversation) = self.conversations.get_mut(&conversation) {
                    conversation.submitted(result);
                }
            }
            Update::Polled {
                conversation,
                result,
            } => {
                if let Some(conversation) = self.conversations.get_mut(&conversation) {
                    conversation.polling = false;
                    conversation.receive(result);
                }
            }
        }
    }

    fn add(&mut self, id: ConversationId) {
        self.conversations.entry(id).or_insert_with(|| {
            self.order.push(id);
            Conversation::new(id)
        });
    }

    fn selected_mut(&mut self) -> Option<&mut Conversation> {
        self.conversations.get_mut(&self.selected?)
    }
}
