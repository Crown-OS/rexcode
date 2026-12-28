//! Drives the composer without a window, through the semantic tree.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, ensure};
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

/// Accepts every command and records it.
struct Daemon {
    events: std::sync::Mutex<Vec<EventEnvelope>>,
}

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut events = self.events.lock().map_err(|_| anyhow!("poisoned"))?;
        match request {
            Request::Submit(envelope) => {
                if let Command::CreateConversation { title } = &envelope.command {
                    let sequence = Sequence(events.len() as u64 + 1);
                    events.push(EventEnvelope {
                        version: PROTOCOL_VERSION,
                        conversation: envelope.conversation,
                        sequence,
                        event: Event::ConversationCreated {
                            title: title.clone(),
                        },
                    });
                }
                Ok(Response::Submitted(Submission::Accepted(Receipt {
                    command_id: envelope.id,
                    sequence: Sequence(events.len() as u64),
                })))
            }
            Request::Subscribe { after, .. } => {
                let new = events.iter().filter(|e| e.sequence > *after);
                Ok(Response::Replay(Replay::Events(new.cloned().collect())))
            }
        }
    }
}

struct Timers(mpsc::Sender<TaskId>);

impl TaskExecutor for Timers {
    fn spawn(&mut self, id: TaskId, _future: TaskFuture) {
        let _ = self.0.send(id);
    }

    fn cancel(&mut self, _id: TaskId) {}
}

struct Desktop {
    ui: Ui,
    timers: mpsc::Receiver<TaskId>,
    frames: u8,
}

impl Desktop {
    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

    fn nodes(&mut self) -> Vec<(SemanticId, Role, String)> {
        // Without frames, a resize is what marks the semantic tree stale.
        self.frames ^= 1;
        let size = 800.0 + f32::from(self.frames);
        self.ui.set_viewport(Size::new(size, size));
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        let mut found = Vec::new();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if let Some(name) = &node.name {
                    found.push((id, node.role, name.clone()));
                }
                stack.extend(node.children.iter().rev().copied());
            }
        }
        found
    }

    fn shows(&mut self, text: &str) -> bool {
        self.nodes().iter().any(|(_, _, name)| name.contains(text))
    }

    fn find(&mut self, role: Role, name: &str) -> anyhow::Result<SemanticId> {
        self.nodes()
            .into_iter()
            .find(|(_, found, label)| *found == role && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no {name}"))
    }

    fn act(&mut self, role: Role, name: &str, action: &UiAction) -> anyhow::Result<()> {
        let id = self.find(role, name)?;
        self.ui.perform(id, action)?;
        Ok(())
    }

    fn type_into(&mut self, field: &str, text: &str) -> anyhow::Result<()> {
        let action = UiAction::TypeText { text: text.into() };
        self.act(Role::TextField, field, &action)
    }

    fn press(&mut self, key: &str) -> anyhow::Result<()> {
        let keybind = key.parse().map_err(|error| anyhow!("{error:?}"))?;
        self.act(Role::TextField, "Message", &UiAction::PressKey { keybind })
    }

    /// The draft as the message field holds it.
    fn draft(&mut self) -> anyhow::Result<String> {
        let id = self.find(Role::TextField, "Message")?;
        let tree = self.ui.semantic_tree();
        let node = tree.get(id).context("the message field is gone")?;
        Ok(node.value.clone().unwrap_or_default())
    }

    /// The files in view, in order, and the chosen one.
    fn mentions(&mut self) -> anyhow::Result<(Vec<String>, String)> {
        let nodes = self.nodes();
        let tree = self.ui.semantic_tree();
        let mut listed = Vec::new();
        let mut chosen = None;
        for (id, role, name) in nodes {
            let Some(path) = name.strip_prefix("Mention ") else {
                continue;
            };
            if role != Role::Button {
                continue;
            }
            let node = tree.get(id).context("a row is gone")?;
            if node.value.as_deref() == Some("Selected") {
                chosen = Some(path.to_owned());
            }
            listed.push(path.to_owned());
        }
        Ok((listed, chosen.context("no row is chosen")?))
    }

    fn focused(&mut self) -> anyhow::Result<bool> {
        let id = self.find(Role::TextField, "Message")?;
        Ok(self.ui.focused_semantic_id() == Some(id))
    }
}

/// A desktop on `project` showing a new, empty chat.
fn new_chat(directory: &Path, project: PathBuf) -> anyhow::Result<Desktop> {
    let index = Index::new(directory.join("list.json"));
    let daemon = Daemon {
        events: Default::default(),
    };
    let store = rexcode_ui::ui::Store::in_memory();
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || Ok(Controller::new(daemon, index, None)?.with_project(project)),
        store,
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));
    let mut desktop = Desktop {
        ui,
        timers,
        frames: 0,
    };
    desktop.tick()?;
    desktop.type_into("New chat title", "Counting")?;
    desktop.act(Role::Button, "New chat", &UiAction::Click)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !desktop.shows("No messages yet.") {
        ensure!(Instant::now() < deadline, "the chat never appeared");
        std::thread::sleep(Duration::from_millis(5));
        desktop.tick()?;
    }
    Ok(desktop)
}

fn wait_for(desktop: &mut Desktop, text: &str) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !desktop.shows(text) {
        ensure!(Instant::now() < deadline, "{text} never appeared");
        std::thread::sleep(Duration::from_millis(5));
        desktop.tick()?;
    }
    Ok(())
}

#[test]
fn a_file_mention_is_completed_as_a_link_without_sending() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = directory.path().join("project");
    std::fs::create_dir_all(project.join("src"))?;
    std::fs::write(project.join("src/lib.rs"), "secret contents")?;
    let mut desktop = new_chat(directory.path(), project)?;

    desktop.type_into("Message", "see @li")?;
    wait_for(&mut desktop, "Mention src/lib.rs")?;
    desktop.press("Enter")?;
    // "see [@lib.rs](src/lib.rs) "
    assert!(desktop.shows("26 characters"));
    assert!(desktop.shows("No messages yet."));
    assert!(!desktop.shows("Dismiss file list"));
    assert!(!desktop.shows("secret contents"));
    assert!(desktop.focused()?);

    // The caret is at the end, so the next `@` there opens the list.
    desktop.type_into("Message", "@")?;
    wait_for(&mut desktop, "Mention src/lib.rs")?;
    Ok(())
}

#[test]
fn a_file_is_attached_as_a_link_with_a_chip_that_removes_it() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = directory.path().join("project");
    std::fs::create_dir_all(project.join("src"))?;
    std::fs::write(project.join("src/lib.rs"), "secret contents")?;
    let mut desktop = new_chat(directory.path(), project)?;

    desktop.act(Role::Button, "Attach file", &UiAction::Click)?;
    wait_for(&mut desktop, "Mention src/lib.rs")?;
    desktop.press("Enter")?;
    assert!(desktop.shows("Open attached file src/lib.rs"));
    assert!(desktop.shows("No messages yet."));

    let remove = "Remove attached file src/lib.rs";
    desktop.act(Role::Button, remove, &UiAction::Click)?;
    assert!(!desktop.shows("attached file"));
    assert!(!desktop.shows("character"));
    assert!(desktop.focused()?);
    Ok(())
}

#[test]
fn escape_keeps_the_file_list_away_until_another_mention() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = new_chat(directory.path(), directory.path().to_owned())?;

    desktop.type_into("Message", "@")?;
    assert!(desktop.shows("Dismiss file list"));
    desktop.press("Escape")?;
    assert!(!desktop.shows("Dismiss file list"));
    desktop.type_into("Message", "li")?;
    assert!(!desktop.shows("Dismiss file list"));
    desktop.type_into("Message", " @")?;
    assert!(desktop.shows("Dismiss file list"));

    // The same place opens again once its `@` was deleted.
    desktop.press("Ctrl+A")?;
    desktop.press("Backspace")?;
    desktop.type_into("Message", "@")?;
    assert!(desktop.shows("Dismiss file list"));
    Ok(())
}

#[test]
fn the_file_list_scrolls_with_its_chosen_row_and_a_new_query_starts_at_the_top()
-> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = directory.path().join("project");
    std::fs::create_dir_all(&project)?;
    let files: Vec<String> = (0..11).map(|n| format!("note{n:02}.md")).collect();
    for file in &files {
        std::fs::write(project.join(file), "")?;
    }
    let mut desktop = new_chat(directory.path(), project)?;
    desktop.type_into("Message", "@")?;
    wait_for(&mut desktop, "Mention note00.md")?;

    let check = |desktop: &mut Desktop, chosen: usize, top: usize| -> anyhow::Result<()> {
        let (listed, lit) = desktop.mentions()?;
        assert_eq!(listed, files[top..top + 8], "row {chosen}");
        assert_eq!(lit, files[chosen]);
        Ok(())
    };
    check(&mut desktop, 0, 0)?;
    for row in 1..11_usize {
        desktop.press("ArrowDown")?;
        check(&mut desktop, row, row.saturating_sub(7))?;
    }
    desktop.press("ArrowDown")?;
    check(&mut desktop, 0, 0)?;
    desktop.press("ArrowUp")?;
    check(&mut desktop, 10, 3)?;
    // Going back up, the list stays until the chosen row reaches its top.
    for row in (0..10_usize).rev() {
        desktop.press("ArrowUp")?;
        check(&mut desktop, row, row.min(3))?;
    }

    desktop.press("ArrowUp")?;
    check(&mut desktop, 10, 3)?;
    // The same files are found, from the top.
    desktop.type_into("Message", "note")?;
    check(&mut desktop, 0, 0)?;
    Ok(())
}

#[test]
fn a_command_runs_from_the_keyboard_and_clears_its_text() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = new_chat(directory.path(), directory.path().to_owned())?;

    desktop.type_into("Message", "/")?;
    assert!(desktop.shows("/files · Open files"));
    // Nothing is running, so there is nothing to interrupt.
    assert!(!desktop.shows("/interrupt"));
    desktop.press("ArrowDown")?;
    desktop.press("Enter")?;
    assert!(desktop.find(Role::TextField, "Message").is_err());

    desktop.act(Role::Button, "Chats", &UiAction::Click)?;
    assert!(desktop.shows("No messages yet."));
    assert!(!desktop.shows("character"));
    Ok(())
}

#[test]
fn an_unknown_command_is_not_sent_until_it_is_dismissed() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = new_chat(directory.path(), directory.path().to_owned())?;

    desktop.type_into("Message", "/zzz")?;
    assert!(desktop.shows("No matching command"));
    desktop.press("Enter")?;
    assert!(desktop.shows("4 characters"));
    desktop.act(Role::Button, "Send", &UiAction::Click)?;
    assert!(desktop.shows("4 characters"));

    desktop.act(Role::TextField, "Message", &UiAction::Focus)?;
    desktop.press("Escape")?;
    assert!(!desktop.shows("No matching command"));
    assert!(desktop.shows("4 characters"));
    Ok(())
}

#[test]
fn shift_enter_continues_a_list_and_leaves_it() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = new_chat(directory.path(), directory.path().to_owned())?;

    desktop.type_into("Message", "9. one")?;
    desktop.press("Shift+Enter")?;
    assert_eq!(desktop.draft()?, "9. one\n10. ");
    assert!(desktop.focused()?);
    desktop.press("Shift+Enter")?;
    assert_eq!(desktop.draft()?, "9. one\n");

    Ok(())
}

#[test]
fn a_break_inside_a_long_draft_keeps_the_caret_in_the_new_item() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = new_chat(directory.path(), directory.path().to_owned())?;
    let head = "a line of the draft before it\n".repeat(300);

    desktop.type_into("Message", &format!("{head}- one\n\ntail"))?;
    desktop.press("ArrowUp")?;
    desktop.press("ArrowUp")?;
    desktop.press("End")?;
    desktop.press("Shift+Enter")?;
    desktop.type_into("Message", "two")?;
    assert_eq!(desktop.draft()?, format!("{head}- one\n- two\n\ntail"));

    // The blank line below is not the item, though the text reads the same.
    desktop.press("ArrowDown")?;
    desktop.press("Shift+Enter")?;
    assert_eq!(desktop.draft()?, format!("{head}- one\n- two\n\n\ntail"));
    Ok(())
}

#[test]
fn a_break_over_a_selection_or_in_a_fence_is_plain() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = new_chat(directory.path(), directory.path().to_owned())?;

    desktop.type_into("Message", "- one")?;
    desktop.press("Shift+ArrowLeft")?;
    desktop.press("Shift+Enter")?;
    assert_eq!(desktop.draft()?, "- on\n");

    desktop.press("Ctrl+A")?;
    desktop.type_into("Message", "```\n- one")?;
    desktop.press("Shift+Enter")?;
    assert_eq!(desktop.draft()?, "```\n- one\n");
    Ok(())
}

#[test]
fn the_count_follows_the_draft_and_expanding_keeps_the_keyboard() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = new_chat(directory.path(), directory.path().to_owned())?;
    assert!(!desktop.shows("character"));

    desktop.type_into("Message", "héllo")?;
    assert!(desktop.shows("5 characters"));
    assert!(!desktop.shows("lines"));

    desktop.press("Shift+Enter")?;
    desktop.type_into("Message", "you")?;
    assert!(desktop.shows("9 characters · 2 lines"));
    assert!(desktop.focused()?);

    desktop.press("Ctrl+A")?;
    desktop.press("Backspace")?;
    assert!(!desktop.shows("character"));
    assert!(desktop.focused()?);
    Ok(())
}
