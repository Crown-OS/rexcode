//! What the views show, derived from a [`Controller`]. Plain values that can be
//! compared, so that only changes reach the toolkit.

use rexcode_protocol::{CommandId, ConversationId, MessageId, Outcome};

use crate::Controller;
use crate::files::Files;
use crate::model::{Author, Conversation, Reference, Row, Screen};
use crate::queue::QueuedMessage;
use crate::sanitize::terminal_text;
use crate::tasks::{Dashboard, Status, Task};

/// The [`ChatItem::status`] of a chat with a running turn.
pub const WORKING: &str = "Working…";

/// One row of the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatItem {
    pub id: ConversationId,
    pub title: String,
    /// Empty when there is nothing to report.
    pub status: &'static str,
    pub selected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum EntryKey {
    Message(MessageId),
    Notice(CommandId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaker {
    You,
    Assistant,
    Notice,
}

/// One row of the transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: EntryKey,
    pub speaker: Speaker,
    pub text: String,
    /// Text the daemon never added, offered back to the composer.
    pub unsent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskCard {
    /// The position keeps list keys unique if a run file repeats an ID.
    pub position: usize,
    pub id: String,
    pub title: String,
    pub status: &'static str,
    /// One line for each field the run file reports.
    pub details: String,
    pub conversation: Option<ConversationId>,
}

/// The queued follow-ups of one chat.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueueView {
    pub items: Vec<QueuedMessage>,
    pub paused: bool,
    pub editing: Option<u64>,
}

/// Everything about one chat outside its transcript and composer text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaneChrome {
    pub title: String,
    /// Shown instead of an empty transcript.
    pub transcript_hint: &'static str,
    /// The history has not arrived and nothing else can be shown in its place.
    pub opening: bool,
    /// The draft can be sent or queued.
    pub can_send: bool,
    /// Sending would queue.
    pub queues: bool,
    pub queue: QueueView,
    pub sending: bool,
    pub can_interrupt: bool,
    /// Progress of the chat, or empty.
    pub activity: &'static str,
    pub submission_error: Option<String>,
    pub sync_error: Option<String>,
}

impl PaneChrome {
    pub fn of(conversation: &Conversation) -> Self {
        Self {
            title: title(conversation),
            transcript_hint: if conversation.tail().is_some() {
                ""
            } else if conversation.loaded() {
                "No messages yet."
            } else {
                "Waiting for the daemon…"
            },
            opening: !conversation.loaded()
                && conversation.transcript_empty()
                && conversation.sync_error().is_none()
                && conversation.submission_error().is_none(),
            can_send: conversation.can_submit(),
            queues: conversation.queues(),
            queue: QueueView {
                items: conversation.queue().items().to_vec(),
                paused: conversation.queue().paused(),
                editing: conversation.queue().editing(),
            },
            sending: conversation.is_sending(),
            can_interrupt: conversation.can_interrupt(),
            activity: if conversation.is_sending() {
                "Sending…"
            } else if conversation.running_turn().is_some() {
                "Assistant is working…"
            } else {
                ""
            },
            submission_error: conversation.submission_error().map(str::to_owned),
            sync_error: conversation.sync_error().map(str::to_owned),
        }
    }
}

/// How to bring `shown` up to date with a transcript: keep that many rows and
/// append the others. `None` if it is current. Unchanged leading rows are
/// compared in place, without copying their text.
pub fn transcript_changes(
    shown: &[Entry],
    conversation: &Conversation,
) -> Option<(usize, Vec<Entry>)> {
    let rows = conversation.rows();
    let keep = shown
        .iter()
        .zip(&rows)
        .take_while(|(shown, row)| match row {
            Row::Message { id, author, text } => {
                shown.key == EntryKey::Message(*id)
                    && shown.speaker == speaker(*author)
                    && shown.text == *text
            }
            Row::Notice { .. } => **shown == entry((*row).clone()),
        })
        .count();
    (keep != shown.len() || keep != rows.len())
        .then(|| (keep, rows.into_iter().skip(keep).map(entry).collect()))
}

/// Everything outside the lists and the composer text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chrome {
    pub screen: Screen,
    pub selected: Option<ConversationId>,
    pub heading: String,
    /// Shown instead of an empty transcript.
    pub transcript_hint: &'static str,
    /// See [`PaneChrome::opening`].
    pub opening: bool,
    pub can_send: bool,
    pub queues: bool,
    pub queue: QueueView,
    /// Chats attached to the selected draft.
    pub attached: Vec<Reference>,
    pub lifted: bool,
    pub sending: bool,
    pub can_interrupt: bool,
    /// Progress of the selected chat, or empty.
    pub activity: &'static str,
    pub submission_error: Option<String>,
    pub sync_error: Option<String>,
    pub error: Option<String>,
    /// Task counts for the dashboard header.
    pub summary: String,
    /// Shown instead of an empty task list.
    pub board_message: String,
    pub files: FilesChrome,
}

/// The Files view apart from its rows and editor text, which are large and are
/// copied only when their versions change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilesChrome {
    pub directory: String,
    pub listing_note: String,
    pub path: Option<String>,
    /// Set when the open file is an image; changes when it is read again.
    pub picture: Option<u64>,
    pub dirty: bool,
    pub loading: bool,
    pub saving: bool,
    pub confirm: Option<String>,
    pub conflicted: bool,
    pub message: String,
}

fn files_chrome(files: &Files) -> FilesChrome {
    FilesChrome {
        directory: files.directory().to_owned(),
        listing_note: files.listing_note().to_owned(),
        path: files.path().map(str::to_owned),
        picture: files.picture_id(),
        dirty: files.dirty(),
        loading: files.loading(),
        saving: files.saving(),
        confirm: files.confirm().map(str::to_owned),
        conflicted: files.conflicted(),
        message: files.message().to_owned(),
    }
}

#[derive(Debug, Default)]
pub struct Snapshot {
    pub chrome: Chrome,
    pub chats: Vec<ChatItem>,
    pub entries: Vec<Entry>,
    pub tasks: Vec<TaskCard>,
    pub draft: String,
}

impl Snapshot {
    pub fn of(controller: &Controller) -> Self {
        Self::build(controller, true)
    }

    /// The UI owns a versioned transcript. Updating controls must not copy it.
    pub(crate) fn controls(controller: &Controller) -> Self {
        Self::build(controller, false)
    }

    fn build(controller: &Controller, include_entries: bool) -> Self {
        let model = controller.model();
        let selected = model.selected();
        let chats = model
            .conversation_ids()
            .iter()
            .filter_map(|id| {
                let conversation = model.conversation(*id)?;
                Some(ChatItem {
                    id: *id,
                    title: title(conversation),
                    status: list_status(conversation),
                    selected: selected == Some(*id),
                })
            })
            .collect();

        let mut chrome = Chrome {
            screen: model.screen,
            selected,
            error: controller.error().map(str::to_owned),
            files: files_chrome(controller.files()),
            ..Chrome::default()
        };
        let mut entries = Vec::new();
        let mut draft = String::new();
        if let Some(conversation) = selected.and_then(|id| model.conversation(id)) {
            if include_entries {
                entries = conversation.rows().into_iter().map(entry).collect();
            }
            draft = conversation.draft().to_owned();
            let pane = PaneChrome::of(conversation);
            chrome.heading = pane.title;
            chrome.opening = pane.opening;
            chrome.can_send = pane.can_send;
            chrome.queues = pane.queues;
            chrome.queue = pane.queue;
            chrome.attached = conversation.attached().to_vec();
            chrome.lifted = model.has_lifted_draft();
            chrome.sending = pane.sending;
            chrome.can_interrupt = pane.can_interrupt;
            chrome.activity = pane.activity;
            chrome.submission_error = pane.submission_error;
            chrome.sync_error = pane.sync_error;
            // Notices count as rows too.
            chrome.transcript_hint = if conversation.transcript_empty() {
                pane.transcript_hint
            } else {
                ""
            };
        }
        match model.screen {
            Screen::Dashboard => chrome.heading = "Dashboard".into(),
            Screen::Files => chrome.heading = "Files".into(),
            Screen::Terminal => chrome.heading = "Terminal".into(),
            Screen::Mcp => chrome.heading = "MCP".into(),
            Screen::Chats if selected.is_none() => chrome.heading = "Chats".into(),
            Screen::Chats => {}
        }

        let tasks = match controller.dashboard() {
            Dashboard::NoRun => {
                chrome.board_message =
                    "No run loaded. Set REXCODE_RUN_PATH to a run file to see its tasks.".into();
                Vec::new()
            }
            Dashboard::Unreadable(error) => {
                chrome.board_message = format!("The run file could not be read.\n{error}");
                Vec::new()
            }
            Dashboard::Loaded(tasks) => {
                if tasks.is_empty() {
                    chrome.board_message = "The run has no tasks.".into();
                }
                chrome.summary = summary(tasks);
                tasks
                    .iter()
                    .enumerate()
                    .map(|(position, task)| card(position, task))
                    .collect()
            }
        };

        Self {
            chrome,
            chats,
            entries,
            tasks,
            draft,
        }
    }
}

fn title(conversation: &Conversation) -> String {
    match conversation.title() {
        Some(title) => title.to_owned(),
        None if conversation.submission_error().is_some() => "Not created".into(),
        None if conversation.loaded() => "Untitled chat".into(),
        None => "Loading…".into(),
    }
}

/// The provider and model a chat is bound to, on one line. It comes only from
/// the chat's own history, never from what was last picked for a new chat.
pub fn binding_label(conversation: &Conversation) -> String {
    let binding = match conversation.binding() {
        None => return "Agent unknown".into(),
        Some(None) => return "Daemon default".into(),
        Some(Some(binding)) => binding,
    };
    let provider = match binding.provider.as_str() {
        "claude" => "Claude",
        "codex" => "Codex",
        "acp" => "ACP",
        "mock" => "Mock",
        other => other,
    };
    let model = binding.model.as_deref().unwrap_or("default model");
    // Both strings come from the journal, so keep them to one clean line.
    terminal_text(&format!("{provider} · {model}")).replace('\n', " ")
}

fn list_status(conversation: &Conversation) -> &'static str {
    if conversation.submission_error().is_some() {
        "Not confirmed"
    } else if conversation.running_turn().is_some() {
        WORKING
    } else {
        ""
    }
}

fn speaker(author: Author) -> Speaker {
    match author {
        Author::User => Speaker::You,
        Author::Assistant => Speaker::Assistant,
    }
}

fn entry(row: Row<'_>) -> Entry {
    match row {
        Row::Message { id, author, text } => Entry {
            key: EntryKey::Message(id),
            speaker: speaker(author),
            text: text.to_owned(),
            unsent: None,
        },
        Row::Notice {
            command,
            outcome,
            unsent,
        } => {
            let mut text = match outcome {
                Outcome::Succeeded => "Done".to_owned(),
                Outcome::Failed(failure) => {
                    format!("Failed: {}", terminal_text(&failure.message))
                }
                Outcome::Cancelled => "Interrupted".to_owned(),
                Outcome::Unresolved { reason } => format!(
                    "Outcome unknown: {}\nIt may have completed. Check before sending again.",
                    terminal_text(reason)
                ),
            };
            if let Some(unsent) = unsent {
                text.push_str("\n\nNot added to the chat:\n");
                text.push_str(unsent);
            }
            Entry {
                key: EntryKey::Notice(command),
                speaker: Speaker::Notice,
                text,
                unsent: unsent.map(str::to_owned),
            }
        }
    }
}

fn status_label(status: Status) -> &'static str {
    match status {
        Status::Pending => "Pending",
        Status::Ready => "Ready",
        Status::Running => "Running",
        Status::Review => "In review",
        Status::Blocked => "Blocked",
        Status::Integrated => "Integrated",
        Status::Verified => "Verified",
    }
}

fn summary(tasks: &[Task]) -> String {
    let mut parts = vec![match tasks.len() {
        1 => "1 task".to_owned(),
        count => format!("{count} tasks"),
    }];
    for status in [
        Status::Running,
        Status::Review,
        Status::Blocked,
        Status::Verified,
    ] {
        let count = tasks.iter().filter(|task| task.status == status).count();
        if count > 0 {
            parts.push(format!("{count} {}", status_label(status).to_lowercase()));
        }
    }
    parts.join(" · ")
}

fn card(position: usize, task: &Task) -> TaskCard {
    let mut details = Vec::new();
    let mut field = |name: &str, value: &Option<String>| {
        if let Some(value) = value {
            details.push(format!("{name}: {value}"));
        }
    };
    field("Waiting for input", &task.pending_input);
    field("Owner", &task.owner);
    field("Agent", &task.agent);
    field("Worktree", &task.worktree);
    field("Tests", &task.tests);
    field("Merge", &task.merge);
    if !task.dependencies.is_empty() {
        details.push(format!("Depends on: {}", task.dependencies.join(", ")));
    }
    match task.critiques.as_deref() {
        Some([]) => details.push("Critiques: none".into()),
        Some(critiques) => {
            details.extend(critiques.iter().map(|text| format!("Critique: {text}")));
        }
        None => {}
    }
    TaskCard {
        position,
        id: task.id.clone(),
        title: task.title.clone(),
        status: status_label(task.status),
        details: details.join("\n"),
        conversation: task.conversation,
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use rexcode_protocol::Failure;

    use super::*;

    #[test]
    fn failure_details_are_sanitized_but_unsent_text_is_kept() {
        let outcome = Outcome::Failed(Failure {
            code: "provider".into(),
            message: "\x1b[31mlogin required\x1b[0m\n".into(),
        });
        let shown = entry(Row::Notice {
            command: CommandId::new(NonZeroU128::MIN),
            outcome: &outcome,
            unsent: Some("\tkeep me"),
        });
        assert_eq!(
            shown.text,
            "Failed: login required\n\nNot added to the chat:\n\tkeep me"
        );
        assert_eq!(shown.unsent.as_deref(), Some("\tkeep me"));
    }
}
