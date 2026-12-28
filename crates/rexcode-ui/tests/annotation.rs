//! Line notes in the Files view, staged into the selected chat's draft.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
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

const SOURCE: &str = "fn main() {\n    let x = 1;\n    run(x);\n}\n";

/// Creates chats and counts the messages sent.
#[derive(Default)]
struct Daemon {
    chats: Mutex<std::collections::BTreeMap<ConversationId, Vec<EventEnvelope>>>,
    sent: Arc<AtomicUsize>,
}

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut chats = self.chats.lock().map_err(|_| anyhow!("poisoned"))?;
        match request {
            Request::Submit(envelope) => {
                let events = chats.entry(envelope.conversation).or_default();
                match &envelope.command {
                    Command::CreateConversation { title } => events.push(EventEnvelope {
                        version: PROTOCOL_VERSION,
                        conversation: envelope.conversation,
                        sequence: Sequence(events.len() as u64 + 1),
                        event: Event::ConversationCreated {
                            title: title.clone(),
                        },
                    }),
                    Command::SendMessage { .. } => {
                        self.sent.fetch_add(1, Ordering::SeqCst);
                    }
                    _ => {}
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
    sent: Arc<AtomicUsize>,
    directory: tempfile::TempDir,
}

impl Desktop {
    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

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
            self.tick()?;
        }
        Ok(())
    }

    fn write(&self, text: &str) -> anyhow::Result<()> {
        std::fs::write(self.directory.path().join("project/app.rs"), text)?;
        Ok(())
    }
}

/// A desktop with a chat holding a draft, and `app.rs` open with its notes.
fn reviewing() -> anyhow::Result<Desktop> {
    let directory = tempfile::tempdir()?;
    let project = directory.path().join("project");
    std::fs::create_dir(&project)?;
    std::fs::write(project.join("app.rs"), SOURCE)?;
    let index = Index::new(directory.path().join("list.json"));
    let daemon = Daemon::default();
    let sent = Arc::clone(&daemon.sent);
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || Ok(Controller::new(daemon, index, None)?.with_project(project)),
        rexcode_ui::ui::Store::in_memory(),
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));
    let mut desktop = Desktop {
        ui,
        timers,
        frames: 0,
        sent,
        directory,
    };
    desktop.tick()?;
    desktop.click("Chats")?;
    desktop.type_into("New chat title", "Review")?;
    desktop.click("New chat")?;
    desktop.wait_for("No messages yet.")?;
    desktop.type_into("Message", "Please fix")?;
    desktop.click("Files")?;
    desktop.wait_for("app.rs")?;
    desktop.click("app.rs")?;
    desktop.wait_for("File contents")?;
    desktop.click("Show Notes (0)")?;
    Ok(desktop)
}

fn add(desktop: &mut Desktop, line: &str, note: &str) -> anyhow::Result<()> {
    desktop.type_into("Note line", line)?;
    desktop.type_into("Note text", note)?;
    desktop.click("Add note")
}

#[test]
fn a_note_follows_its_line_and_is_staged_without_sending() -> anyhow::Result<()> {
    let mut desktop = reviewing()?;
    add(&mut desktop, "3", "Rename this.")?;
    desktop.wait_for("app.rs:3 · Rename this.")?;

    desktop.write(&format!("// one\n// two\n{SOURCE}"))?;
    desktop.wait_for("app.rs:5 · Rename this.")?;

    // Notes outlive the view.
    desktop.click("Chats")?;
    desktop.click("Files")?;
    desktop.wait_for("app.rs:5 · Rename this.")?;
    desktop.click("Select app.rs:5")?;
    desktop.click("Stage selected notes")?;
    desktop.click("Chats")?;
    let (_, draft) = desktop.find(Role::TextField, "Message")?;
    assert_eq!(
        draft,
        "Please fix\n\nReview comments (each cites the workspace file and line it belongs to):\n\
         - app.rs:5: Rename this."
    );
    assert_eq!(desktop.sent.load(Ordering::SeqCst), 0);
    Ok(())
}

#[test]
fn stale_notes_are_flagged_edited_and_removed() -> anyhow::Result<()> {
    let mut desktop = reviewing()?;
    add(&mut desktop, "99", "Out of range.")?;
    desktop.wait_for("Enter a line from 1 to 4.")?;
    assert!(desktop.shows("Notes (0)"));

    let mut desktop = reviewing()?;
    add(&mut desktop, "3", "Rename this.")?;
    desktop.write(&SOURCE.replace("run(x)", "walk(x)"))?;
    desktop.wait_for("app.rs:3 (stale) · Rename this.")?;

    // Editing the words alone must not anchor a stale note anew.
    desktop.click("Edit note app.rs:3")?;
    desktop.type_into("Note text", "Soon. ")?;
    desktop.click("Save note")?;
    assert!(desktop.shows("app.rs:3 (stale) · "));
    assert!(desktop.shows("Soon."));

    desktop.click("Remove note app.rs:3")?;
    assert!(desktop.shows("Notes (0)"));
    Ok(())
}
