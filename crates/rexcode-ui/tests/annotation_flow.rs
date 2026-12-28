//! How an annotation session over file lines numbers, ends and stages notes.

use std::collections::BTreeMap;
use std::sync::{Mutex, mpsc};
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

/// Creates chats, which is all that staging needs.
#[derive(Default)]
struct Daemon {
    chats: Mutex<BTreeMap<ConversationId, Vec<EventEnvelope>>>,
}

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut chats = self.chats.lock().map_err(|_| anyhow!("poisoned"))?;
        match request {
            Request::Submit(envelope) => {
                let events = chats.entry(envelope.conversation).or_default();
                if let Command::CreateConversation { title } = &envelope.command {
                    events.push(EventEnvelope {
                        version: PROTOCOL_VERSION,
                        conversation: envelope.conversation,
                        sequence: Sequence(events.len() as u64 + 1),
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
            Request::Subscribe {
                conversation,
                after,
                ..
            } => {
                let events = chats.entry(*conversation).or_default();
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
    _directory: tempfile::TempDir,
}

impl Desktop {
    fn nodes(&mut self) -> Vec<(SemanticId, Role, String, String)> {
        // Without frames, a resize is what marks the semantic tree stale.
        self.frames ^= 1;
        let size = 900.0 + f32::from(self.frames);
        self.ui.set_viewport(Size::new(size, size));
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        let mut found = Vec::new();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if let Some(name) = &node.name {
                    let value = node.value.as_deref().unwrap_or_default().to_owned();
                    found.push((id, node.role, name.clone(), value));
                }
                stack.extend(node.children.iter().rev().copied());
            }
        }
        found
    }

    fn find(&mut self, role: Role, name: &str) -> anyhow::Result<(SemanticId, String)> {
        self.nodes()
            .into_iter()
            .find(|(_, found, label, _)| *found == role && label == name)
            .map(|(id, _, _, value)| (id, value))
            .with_context(|| format!("no {name}"))
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        let (id, _) = self.find(Role::Button, name)?;
        self.ui.perform(id, &UiAction::Click)?;
        Ok(())
    }

    fn type_into(&mut self, field: &str, text: &str) -> anyhow::Result<()> {
        let (id, _) = self.find(Role::TextField, field)?;
        self.ui
            .perform(id, &UiAction::TypeText { text: text.into() })?;
        Ok(())
    }

    fn value(&mut self, field: &str) -> anyhow::Result<String> {
        Ok(self.find(Role::TextField, field)?.1)
    }

    fn escape(&mut self, field: &str) -> anyhow::Result<()> {
        let (id, _) = self.find(Role::TextField, field)?;
        self.ui.perform(id, &UiAction::Focus)?;
        let keybind = "Escape".parse().map_err(|e| anyhow!("{e:?}"))?;
        self.ui.perform(id, &UiAction::PressKey { keybind })?;
        Ok(())
    }

    fn shows(&mut self, part: &str) -> bool {
        self.nodes()
            .iter()
            .any(|(_, _, name, _)| name.contains(part))
    }

    /// Ticks until some node's name contains `part`.
    fn wait_for(&mut self, part: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.shows(part) {
            ensure!(Instant::now() < deadline, "never showed {part}");
            std::thread::sleep(Duration::from_millis(5));
            let id = self.timers.try_recv().context("no timer is scheduled")?;
            self.ui.complete_task(id, Box::new(()));
        }
        Ok(())
    }

    fn add(&mut self, line: &str, note: &str) -> anyhow::Result<()> {
        self.type_into("Note line", line)?;
        self.type_into("Note text", note)?;
        self.click("Add note")
    }
}

/// A desktop with a chat, and `a.rs` open with its notes beside `b.rs`.
fn annotating() -> anyhow::Result<Desktop> {
    let directory = tempfile::tempdir()?;
    let project = directory.path().join("project");
    std::fs::create_dir(&project)?;
    std::fs::write(project.join("a.rs"), "one\ntwo\nthree\n")?;
    std::fs::write(project.join("b.rs"), "four\nfive\n")?;
    let index = Index::new(directory.path().join("list.json"));
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || Ok(Controller::new(Daemon::default(), index, None)?.with_project(project)),
        rexcode_ui::ui::Store::in_memory(),
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));
    let mut desktop = Desktop {
        ui,
        timers,
        frames: 0,
        _directory: directory,
    };
    let id = desktop.timers.try_recv().context("no timer is scheduled")?;
    desktop.ui.complete_task(id, Box::new(()));
    desktop.click("Chats")?;
    desktop.type_into("New chat title", "Review")?;
    desktop.click("New chat")?;
    desktop.wait_for("No messages yet.")?;
    desktop.click("Files")?;
    desktop.wait_for("a.rs")?;
    desktop.click("a.rs")?;
    desktop.wait_for("File contents")?;
    desktop.click("Show Notes (0)")?;
    Ok(desktop)
}

#[test]
fn numbers_close_up_when_the_middle_note_leaves() -> anyhow::Result<()> {
    let mut desktop = annotating()?;
    for (line, note) in [("1", "First."), ("2", "Second."), ("3", "Third.")] {
        desktop.add(line, note)?;
    }
    desktop.wait_for("3 · a.rs:3 · Third.")?;
    desktop.click("Remove note a.rs:2")?;
    assert!(desktop.shows("1 · a.rs:1 · First."));
    assert!(desktop.shows("2 · a.rs:3 · Third."));
    assert!(!desktop.shows("Second."));
    Ok(())
}

#[test]
fn another_file_ends_an_edit_and_drops_the_typed_line() -> anyhow::Result<()> {
    let mut desktop = annotating()?;
    desktop.add("2", "Second.")?;
    desktop.click("Edit note a.rs:2")?;
    desktop.click("b.rs")?;
    desktop.wait_for("Add note")?;
    assert_eq!(desktop.value("Note line")?, "");
    assert_eq!(desktop.value("Note text")?, "");

    desktop.type_into("Note line", "2")?;
    desktop.type_into("Note text", "Kept.")?;
    desktop.click("a.rs")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !desktop.value("Note line")?.is_empty() {
        ensure!(Instant::now() < deadline, "the line stayed");
        std::thread::sleep(Duration::from_millis(5));
        let id = desktop.timers.try_recv().context("no timer is scheduled")?;
        desktop.ui.complete_task(id, Box::new(()));
    }
    assert_eq!(desktop.value("Note text")?, "Kept.");
    Ok(())
}

#[test]
fn escape_ends_an_edit_and_leaves_the_note() -> anyhow::Result<()> {
    let mut desktop = annotating()?;
    desktop.add("2", "Second.")?;
    desktop.click("Edit note a.rs:2")?;
    desktop.escape("Note text")?;
    assert!(desktop.shows("Add note"));
    assert_eq!(desktop.value("Note line")?, "");
    assert_eq!(desktop.value("Note text")?, "");
    assert!(desktop.shows("1 · a.rs:2 · Second."));
    Ok(())
}

#[test]
fn more_than_24_notes_are_not_staged_at_once() -> anyhow::Result<()> {
    let mut desktop = annotating()?;
    for n in 1..=25 {
        desktop.add("1", &format!("Note {n}."))?;
    }
    // Every note cites the same line, so each click takes the next unselected.
    for _ in 0..25 {
        desktop.click("Select a.rs:1")?;
    }
    desktop.click("Stage selected notes")?;
    assert!(desktop.shows("Stage at most 24 notes at a time."));

    desktop.click("Deselect a.rs:1")?;
    desktop.click("Stage selected notes")?;
    assert!(desktop.shows("Added to the chat draft."));
    Ok(())
}
