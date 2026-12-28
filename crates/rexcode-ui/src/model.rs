//! Application state. It performs no I/O; actions return the [`Job`] to run.

use std::collections::BTreeMap;

use anyhow::{Context, ensure};
use rexcode_cli::request;
use rexcode_protocol::{
    Command, CommandEnvelope, CommandId, ConversationId, ConversationState, Event, EventEnvelope,
    MessageId, Outcome, PROTOCOL_VERSION, Replay, Request, Response,
};

use crate::queue::{Queue, QueuedMessage};
use crate::worker::{Job, Update};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Dashboard,
    Chats,
    Files,
    Terminal,
    Mcp,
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
    /// What a message was made from, to clear it from the composer.
    sent: Option<Sent>,
    /// The queued message being sent, to put back if it is given up on.
    queued: Option<QueuedMessage>,
}

#[derive(Debug)]
struct Sent {
    draft: String,
    attached: Vec<Reference>,
}

/// The most chats [`Model::attach`] puts on one draft.
pub const MAX_REFERENCES: usize = 8;
const REFERENCES_HEADER: &str = "Chats attached:\n";
const REFERENCE_SCHEME: &str = "](rexcode-chat:";

/// Another chat named by a draft. Only its ID and title are ever sent.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Reference {
    pub id: ConversationId,
    /// The title when attached, without characters that would break the link.
    pub title: String,
}

impl Reference {
    fn new(id: ConversationId, title: &str) -> Self {
        let title = title
            .chars()
            .map(|c| match c {
                '[' => '(',
                ']' => ')',
                c if c.is_control() => ' ',
                c => c,
            })
            .collect();
        Self { id, title }
    }

    fn parse(line: &str) -> Option<Self> {
        let line = line.strip_prefix("- [")?.strip_suffix(')')?;
        let (title, id) = line.rsplit_once(REFERENCE_SCHEME)?;
        Some(Self::new(id.parse().ok()?, title))
    }
}

/// The exact text sent for `draft` with `attached`.
pub fn compose_message(draft: &str, attached: &[Reference]) -> String {
    let mut text = draft.to_owned();
    if attached.is_empty() {
        return text;
    }
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(REFERENCES_HEADER);
    for (index, reference) in attached.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        text.push_str("- [");
        text.push_str(&reference.title);
        text.push_str(REFERENCE_SCHEME);
        text.push_str(&reference.id.to_string());
        text.push(')');
    }
    text
}

/// Undoes [`compose_message`]. Text without a well formed list at its end is
/// returned whole.
pub fn split_message(text: &str) -> (&str, Vec<Reference>) {
    let parts = text
        .rsplit_once("\n\nChats attached:\n")
        .or_else(|| Some(("", text.strip_prefix(REFERENCES_HEADER)?)));
    if let Some((body, list)) = parts
        && list.lines().take(MAX_REFERENCES + 1).count() <= MAX_REFERENCES
        && let Some(attached) = list.split('\n').map(Reference::parse).collect()
    {
        return (body, attached);
    }
    (text, Vec::new())
}

#[derive(Debug)]
pub struct Conversation {
    state: ConversationState,
    draft: String,
    attached: Vec<Reference>,
    pending: Option<Pending>,
    running: BTreeMap<CommandId, Running>,
    notices: Vec<Notice>,
    polling: bool,
    loaded: bool,
    sync_error: Option<String>,
    /// When the daemon last answered a subscription with history.
    answered: Option<std::time::Instant>,
    watched: bool,
    queue: Queue,
}

/// Answers closer together than this mean the chat was followed in between.
const FOLLOWING: std::time::Duration = std::time::Duration::from_secs(10);

impl Conversation {
    fn new(id: ConversationId) -> Self {
        Self {
            state: ConversationState::new(id),
            draft: String::new(),
            attached: Vec::new(),
            pending: None,
            running: BTreeMap::new(),
            notices: Vec::new(),
            polling: false,
            loaded: false,
            sync_error: None,
            answered: None,
            watched: false,
            queue: Queue::default(),
        }
    }

    /// Follow-ups waiting for the running turn.
    /// Includes the front item until the daemon confirms ownership.
    pub(crate) fn unsent_follow_ups(&self) -> impl Iterator<Item = &String> {
        self.pending
            .iter()
            .filter_map(|p| p.queued.as_ref())
            .chain(self.queue.items())
            .map(|m| &m.text)
    }

    pub(crate) fn awaiting_queued_receipt(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.queued.is_some())
    }

    pub fn queue(&self) -> &Queue {
        &self.queue
    }

    /// The sequence of the last event applied.
    pub(crate) fn through(&self) -> u64 {
        self.state.through().0
    }

    /// Whether the latest answer continued from a recent one, so that its
    /// events are new rather than caught up on.
    pub(crate) fn watched(&self) -> bool {
        self.watched
    }

    fn answer(&mut self) {
        let now = std::time::Instant::now();
        self.watched = self
            .answered
            .replace(now)
            .is_some_and(|then| now.duration_since(then) < FOLLOWING);
        self.loaded = true;
        self.sync_error = None;
    }

    /// `None` until the daemon has reported the conversation.
    pub fn title(&self) -> Option<&str> {
        self.state.title()
    }

    /// What replayed history says the chat is bound to. `None` until it has
    /// reported the chat's creation, `Some(None)` for a chat that follows the
    /// daemon's default.
    pub fn binding(&self) -> Option<Option<&rexcode_protocol::ModelBinding>> {
        self.state.title().map(|_| self.state.binding())
    }

    pub(crate) fn tail(&self) -> Option<&rexcode_protocol::Message> {
        self.state.messages().last()
    }

    pub fn draft(&self) -> &str {
        &self.draft
    }

    /// The chats that go with the selected chat's next message.
    pub fn attached(&self) -> &[Reference] {
        &self.attached
    }

    fn accepts(&self, target: ConversationId, incoming: &[Reference]) -> bool {
        let mut count = self.attached.len();
        for r in incoming {
            if r.id == target {
                return false;
            }
            if !self.attached.iter().any(|a| a.id == r.id) {
                count += 1;
                if count > MAX_REFERENCES {
                    return false;
                }
            }
        }
        true
    }

    /// Adds those not already attached.
    fn merge(&mut self, references: Vec<Reference>) {
        for reference in references {
            if self.attached.iter().all(|r| r.id != reference.id) {
                self.attached.push(reference);
            }
        }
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
            && !self.queue.holds()
            && !self.draft.trim().is_empty()
    }

    /// Whether sending now would add to the queue instead.
    pub fn queues(&self) -> bool {
        // A draft still being sent must not be queued as well.
        let free = self
            .pending
            .as_ref()
            .is_none_or(|p| p.error.is_none() && p.sent.is_none());
        free && (!self.running.is_empty() || self.queue.holds())
    }

    pub fn can_queue(&self) -> bool {
        self.title().is_some()
            && self.queues()
            && self.queue.items().len() + usize::from(self.awaiting_queued_receipt())
                < crate::queue::MAX_QUEUED_MESSAGES
            && !self.draft.trim().is_empty()
    }

    /// Whether the draft can be sent or queued.
    pub fn can_submit(&self) -> bool {
        self.can_send() || self.can_queue()
    }

    pub(crate) fn turn_outcome(&self, turn: CommandId) -> Option<&Outcome> {
        self.state.command(turn)?.outcome.as_ref()
    }

    pub(crate) fn transcript_empty(&self) -> bool {
        self.state.messages().is_empty() && self.notices.is_empty()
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
            self.answer();
            return;
        }
        let before = self.state.messages().len();
        if let Err(error) = self.state.resume(&replay) {
            self.sync_error = Some(error.to_string());
            return;
        }
        self.answer();
        let (events, shown) = match &replay {
            Replay::Events(events) => (events, before),
            Replay::Snapshot { snapshot, events } => {
                // Commands finished inside the snapshot report no events.
                let queue = &mut self.queue;
                self.running
                    .retain(|id, _| match snapshot.state.command(*id) {
                        Some(record) => match &record.outcome {
                            None => true,
                            Some(outcome) => {
                                queue.turn_ended(*id, outcome);
                                false
                            }
                        },
                        None => {
                            queue.pause();
                            false
                        }
                    });
                (events, snapshot.state.messages().len())
            }
        };
        // A snapshot reports no events for what it already covers.
        if let Replay::Snapshot { snapshot, .. } = &replay
            && let Some(command) = self.queue.awaiting()
            && let Some(record) = snapshot.state.command(command)
        {
            let outcome = record.outcome.clone();
            self.queue_turn_started(command);
            if let Some(outcome) = outcome {
                self.queue.turn_ended(command, &outcome);
            }
        }
        self.observe(events, shown);
    }

    fn queue_turn_started(&mut self, command: CommandId) {
        // The daemon has it, so it must not return to the queue.
        if self.queue.turn_started(command)
            && let Some(pending) = &mut self.pending
        {
            pending.queued = None;
        }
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
                    self.queue_turn_started(*command_id);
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
                    if turn.is_some() || self.queue.awaiting() == Some(*command_id) {
                        self.queue.turn_ended(*command_id, outcome);
                    }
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

    fn submit(&mut self, request: Request, sent: Option<Sent>) -> Job {
        self.pending = Some(Pending {
            request: request.clone(),
            error: None,
            sent,
            queued: None,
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
                if pending.queued.is_some() {
                    self.queue.pause();
                }
            }
            return;
        }
        let Some(sent) = self.pending.take().and_then(|pending| pending.sent) else {
            return;
        };
        // Keep anything typed or attached while the message was in flight.
        if self.draft == sent.draft {
            self.draft.clear();
        }
        self.attached.retain(|r| !sent.attached.contains(r));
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
        self.create_with_choice(command, title, &crate::new_chat::Choice::default())
    }

    pub fn create_with_choice(
        &mut self,
        command: CommandId,
        title: &str,
        choice: &crate::new_chat::Choice,
    ) -> anyhow::Result<Job> {
        let title = title.trim();
        ensure!(!title.is_empty(), "a chat needs a title");
        let id = request::created_conversation(command)?;
        let request = match choice.binding()? {
            None => request::create_conversation(command, title.into())?,
            Some(binding) => request::create_bound_conversation(command, title.into(), binding)?,
        };
        self.open(id);
        let conversation = self.conversations.get_mut(&id).context("unknown chat")?;
        Ok(conversation.submit(request, None))
    }

    /// The chats that can be attached to `target`, newest first.
    pub fn attachable(&self, target: ConversationId) -> Vec<Reference> {
        let Some(chat) = self.conversations.get(&target) else {
            return Vec::new();
        };
        if chat.attached.len() >= MAX_REFERENCES {
            return Vec::new();
        }
        self.order
            .iter()
            .rev()
            .filter(|id| **id != target && chat.attached.iter().all(|r| r.id != **id))
            .filter_map(|id| Some(Reference::new(*id, self.conversations.get(id)?.title()?)))
            .collect()
    }

    /// Attaches the chat `id` to the draft of `target`. Returns whether it was
    /// added, which it is not while `target` is sending.
    pub fn attach(&mut self, target: ConversationId, id: ConversationId) -> bool {
        let Some(reference) = self.attachable(target).into_iter().find(|r| r.id == id) else {
            return false;
        };
        match self.conversations.get_mut(&target) {
            Some(chat) if !chat.is_sending() => {
                chat.attached.push(reference);
                true
            }
            _ => false,
        }
    }

    pub fn detach(&mut self, target: ConversationId, id: ConversationId) {
        if let Some(chat) = self.conversations.get_mut(&target)
            && !chat.is_sending()
        {
            chat.attached.retain(|r| r.id != id);
        }
    }

    /// Puts an unsent message back into an empty selected draft, with the
    /// chats it named attached again.
    pub fn restore_draft(&mut self, text: &str) {
        if let Some(id) = self.selected
            && let Some(chat) = self.selected_mut()
            && chat.draft.is_empty()
        {
            let (body, attached) = split_message(text);
            if !chat.accepts(id, &attached) {
                chat.draft = text.to_owned();
                return;
            }
            chat.draft = body.to_owned();
            chat.merge(attached);
        }
    }

    /// Puts a draft saved by an earlier run into a known chat.
    pub(crate) fn recover_draft(&mut self, id: ConversationId, text: &str, attached: &[Reference]) {
        if let Some(chat) = self.conversations.get_mut(&id)
            && chat.accepts(id, attached)
        {
            chat.draft = text.to_owned();
            chat.merge(
                attached
                    .iter()
                    .map(|r| Reference::new(r.id, &r.title))
                    .collect(),
            );
        }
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

    /// Check before committing either the transfer file or the in-memory slot.
    pub(crate) fn can_insert(&self) -> bool {
        let Some(text) = self.lifted.as_deref() else {
            return true;
        };
        let Some(id) = self.selected else {
            return false;
        };
        self.conversation(id)
            .is_some_and(|chat| chat.accepts(id, &split_message(text).1))
    }

    /// One transfer slot per window. Never replace an undelivered draft.
    pub fn move_draft(&mut self) {
        if !self.can_insert() {
            return;
        }
        let Some(chat) = self.selected.and_then(|id| self.conversations.get_mut(&id)) else {
            return;
        };
        if chat.is_sending() {
            return;
        }
        if let Some(lifted) = self.lifted.take() {
            let (text, attached) = split_message(&lifted);
            if chat.draft.is_empty() {
                chat.draft = text.to_owned();
            } else if !text.is_empty() {
                chat.draft.reserve(2 + text.len());
                chat.draft.push_str("\n\n");
                chat.draft.push_str(text);
            }
            chat.merge(attached);
        } else if !chat.draft.trim().is_empty() || !chat.attached.is_empty() {
            // The transfer slot holds text, so chips travel as they are sent.
            self.lifted = Some(compose_message(&chat.draft, &chat.attached));
            chat.draft.clear();
            chat.attached.clear();
        }
    }

    /// Sends the selected draft. The draft is kept until a receipt arrives.
    pub fn send(&mut self, command: CommandId) -> anyhow::Result<Job> {
        self.send_message(self.selected.context("no chat is selected")?, command, true)
    }

    /// Sends the draft of any chat, leaving the selection alone. This is for
    /// side panes, which show no chips, so attached chats stay behind.
    pub fn send_to(&mut self, id: ConversationId, command: CommandId) -> anyhow::Result<Job> {
        self.send_message(id, command, false)
    }

    fn send_message(
        &mut self,
        id: ConversationId,
        command: CommandId,
        with_attached: bool,
    ) -> anyhow::Result<Job> {
        let conversation = self
            .conversations
            .get_mut(&id)
            .context("chat is no longer available")?;
        ensure!(conversation.can_send(), "the chat cannot send yet");
        let sent = Sent {
            draft: conversation.draft.clone(),
            attached: if with_attached {
                conversation.attached.clone()
            } else {
                Vec::new()
            },
        };
        let text = compose_message(&sent.draft, &sent.attached);
        let request = request::send_message(command, id, text)?;
        Ok(conversation.submit(request, Some(sent)))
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
        // Stopping the assistant also stops what would follow.
        conversation.queue.pause();
        let request = Request::Submit(CommandEnvelope {
            version: PROTOCOL_VERSION,
            id: command,
            conversation: conversation.state.conversation(),
            command: Command::Interrupt { target },
        });
        Ok(conversation.submit(request, None))
    }

    /// Moves the draft of a chat to its queue. Returns whether it was queued.
    /// As with [`Model::send_to`], side panes leave attached chats behind.
    pub fn enqueue(&mut self, id: ConversationId, with_attached: bool) -> bool {
        let Some(chat) = self.conversations.get_mut(&id).filter(|c| c.can_queue()) else {
            return false;
        };
        let attached = if with_attached {
            std::mem::take(&mut chat.attached)
        } else {
            Vec::new()
        };
        chat.queue.push(compose_message(&chat.draft, &attached));
        chat.draft.clear();
        true
    }

    pub fn queue_mut(&mut self, id: ConversationId) -> Option<&mut Queue> {
        self.conversations.get_mut(&id).map(|chat| &mut chat.queue)
    }

    /// Edits the body of a queued message. Its attached chats stay with it.
    pub fn edit_queued(&mut self, id: ConversationId, message: u64) {
        if let Some(queue) = self.queue_mut(id)
            && let Some(item) = queue.items().iter().find(|item| item.id == message)
        {
            let body = split_message(&item.text).0.to_owned();
            queue.begin_edit(message, body);
        }
    }

    pub fn save_queued(&mut self, id: ConversationId) {
        if let Some(queue) = self.queue_mut(id) {
            queue.save_edit(|old, body| compose_message(body, &split_message(old).1));
        }
    }

    /// Lets a paused queue go on.
    pub fn resume_queue(&mut self, id: ConversationId) {
        if let Some(chat) = self.conversations.get_mut(&id)
            && chat.pending.is_none()
        {
            let idle = chat.running.is_empty() && chat.queue.awaiting().is_none();
            chat.queue.resume(idle);
        }
    }

    /// The chats whose next queued message can go now.
    pub fn deliverable(&self) -> Vec<ConversationId> {
        self.conversations
            .iter()
            .filter(|(_, c)| {
                c.queue.due().is_some()
                    && c.pending.is_none()
                    && c.running.is_empty()
                    && c.loaded
                    && c.sync_error.is_none()
            })
            .map(|(id, _)| *id)
            .collect()
    }

    /// Sends the next queued message of a [`Model::deliverable`] chat.
    pub fn deliver(&mut self, id: ConversationId, command: CommandId) -> anyhow::Result<Job> {
        ensure!(self.deliverable().contains(&id), "no queued message is due");
        let chat = self
            .conversations
            .get_mut(&id)
            .context("chat is no longer available")?;
        let message = chat.queue.take(command).context("nothing is queued")?;
        match request::send_message(command, id, message.text.clone()) {
            Ok(request) => {
                let job = chat.submit(request, None);
                if let Some(pending) = &mut chat.pending {
                    pending.queued = Some(message);
                }
                Ok(job)
            }
            Err(error) => {
                chat.queue.restore(message);
                Err(error)
            }
        }
    }

    /// Resends the failed submission of the selected chat.
    pub fn retry(&mut self) -> Option<Job> {
        self.retry_chat(self.selected?)
    }

    pub fn retry_chat(&mut self, id: ConversationId) -> Option<Job> {
        let conversation = self.conversations.get_mut(&id)?;
        let pending = conversation.pending.as_mut()?;
        pending.error.take()?;
        Some(Job::Submit {
            conversation: id,
            request: pending.request.clone(),
        })
    }

    /// Gives up on a failed submission. The daemon may still have recorded it.
    pub fn discard(&mut self) {
        if let Some(id) = self.selected {
            self.discard_chat(id);
        }
    }

    pub fn discard_chat(&mut self, id: ConversationId) {
        if let Some(chat) = self.conversations.get_mut(&id)
            && let Some(pending) = &mut chat.pending
            && pending.error.is_some()
            && let Some(message) = pending.queued.take()
        {
            chat.queue.restore(message);
        }
        if let Some(conversation) = self.conversations.get_mut(&id)
            && let Some(pending) = conversation.pending.take_if(|p| p.error.is_some())
            && matches!(
                pending.request,
                Request::Submit(CommandEnvelope {
                    command: Command::CreateConversation { .. }
                        | Command::CreateBoundConversation { .. },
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
                        || !c.running.is_empty()
                        || c.queue.awaiting().is_some())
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
