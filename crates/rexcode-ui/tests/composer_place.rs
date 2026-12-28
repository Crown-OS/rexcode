//! The composer's local project and Git context, through the semantic tree.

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

/// Accepts every command, creating the chats asked for.
#[derive(Default)]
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

    fn act(&mut self, role: Role, name: &str, action: &UiAction) -> anyhow::Result<()> {
        let id = self
            .nodes()
            .into_iter()
            .find(|(_, found, label)| *found == role && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no {name}"))?;
        self.ui.perform(id, action)?;
        Ok(())
    }

    fn wait_for(&mut self, text: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.shows(text) {
            ensure!(Instant::now() < deadline, "{text} never appeared");
            std::thread::sleep(Duration::from_millis(5));
            self.tick()?;
        }
        Ok(())
    }
}

/// A desktop on `project` showing a new, empty chat.
fn new_chat(directory: &Path, project: PathBuf) -> anyhow::Result<Desktop> {
    let index = Index::new(directory.join("list.json"));
    let store = rexcode_ui::ui::Store::in_memory();
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || Ok(Controller::new(Daemon::default(), index, None)?.with_project(project)),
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
    let title = UiAction::TypeText {
        text: "Place".into(),
    };
    desktop.act(Role::TextField, "New chat title", &title)?;
    desktop.act(Role::Button, "New chat", &UiAction::Click)?;
    desktop.wait_for("No messages yet.")?;
    Ok(desktop)
}

#[test]
fn the_project_and_branch_are_named_and_files_opens() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = directory.path().join("atlas");
    std::fs::create_dir_all(project.join(".git"))?;
    std::fs::write(project.join(".git/HEAD"), "ref: refs/heads/fix/loop\n")?;
    let mut desktop = new_chat(directory.path(), project)?;

    desktop.wait_for("Branch: fix/loop")?;
    assert!(desktop.shows("Local project: atlas"));
    assert!(!desktop.shows("Worktree"));

    desktop.act(Role::Button, "Open Files", &UiAction::Click)?;
    desktop.wait_for("Toggle File Tree")?;
    assert!(!desktop.shows("Local project:"));
    Ok(())
}

#[test]
fn a_linked_worktree_with_a_detached_head_says_both() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = directory.path().join("tree");
    let metadata = directory.path().join("metadata");
    std::fs::create_dir(&project)?;
    std::fs::create_dir(&metadata)?;
    std::fs::write(project.join(".git"), "gitdir: ../metadata\n")?;
    std::fs::write(metadata.join("commondir"), "..\n")?;
    std::fs::write(metadata.join("HEAD"), "1a2b3c4d".repeat(5))?;
    let mut desktop = new_chat(directory.path(), project)?;

    desktop.wait_for("Worktree · Detached at 1a2b3c4")?;
    Ok(())
}

#[test]
fn a_git_directory_elsewhere_is_not_taken_for_a_worktree() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = directory.path().join("module");
    let metadata = directory.path().join("metadata");
    std::fs::create_dir(&project)?;
    std::fs::create_dir(&metadata)?;
    std::fs::write(project.join(".git"), "gitdir: ../metadata\n")?;
    std::fs::write(metadata.join("HEAD"), "ref: refs/heads/main\n")?;
    let mut desktop = new_chat(directory.path(), project)?;

    desktop.wait_for("Branch: main")?;
    assert!(!desktop.shows("Worktree"));
    Ok(())
}

#[test]
fn an_oversized_head_is_not_read() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = directory.path().join("broken");
    std::fs::create_dir_all(project.join(".git"))?;
    let long = format!("ref: refs/heads/{}", "a".repeat(5000));
    std::fs::write(project.join(".git/HEAD"), long)?;
    let mut desktop = new_chat(directory.path(), project)?;

    desktop.wait_for("Git branch unavailable")?;
    assert!(desktop.shows("Local project: broken"));
    Ok(())
}
