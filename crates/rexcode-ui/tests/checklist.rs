//! The per-chat task checklist, driven through the semantic tree of the real
//! views. The daemon test double only accepts chat creation.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

struct Daemon(mpsc::Sender<Command>);

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        match request {
            Request::Submit(envelope) => {
                self.0.send(envelope.command.clone())?;
                Ok(Response::Submitted(Submission::Accepted(Receipt {
                    command_id: envelope.id,
                    sequence: Sequence(1),
                })))
            }
            Request::Subscribe { .. } => Ok(Response::Replay(Replay::Events(Vec::new()))),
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

struct Window {
    ui: Ui,
    timers: mpsc::Receiver<TaskId>,
    commands: mpsc::Receiver<Command>,
    frames: u8,
}

impl Window {
    fn launch(directory: &Path) -> anyhow::Result<Self> {
        let index = Index::new(directory.join("list.json"));
        let (sent, commands) = mpsc::channel();
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Controller::new(Daemon(sent), index, None),
            rexcode_ui::ui::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        let mut window = Self {
            ui,
            timers,
            commands,
            frames: 0,
        };
        window.tick()?;
        Ok(window)
    }

    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

    fn find(&mut self, role: Role, name: &str) -> Option<SemanticId> {
        // Without frames, a resize is what marks the semantic tree stale.
        self.frames ^= 1;
        let size = 1400.0 + f32::from(self.frames);
        self.ui.set_viewport(Size::new(size, size));
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<_> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            let node = tree.get(id)?;
            if node.role == role && node.name.as_deref() == Some(name) {
                return Some(id);
            }
            stack.extend(node.children.iter().copied());
        }
        None
    }

    fn wait_for(&mut self, role: Role, name: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.find(role, name).is_none() {
            ensure!(Instant::now() < deadline, "never showed {name}");
            std::thread::sleep(Duration::from_millis(5));
            self.tick()?;
        }
        Ok(())
    }

    fn click(&mut self, role: Role, name: &str) -> anyhow::Result<()> {
        let id = self
            .find(role, name)
            .with_context(|| format!("no {name}"))?;
        self.ui.perform(id, &UiAction::Click)?;
        Ok(())
    }

    fn press(&mut self, name: &str) -> anyhow::Result<()> {
        self.click(Role::Button, name)
    }

    fn type_into(&mut self, field: &str, text: &str) -> anyhow::Result<()> {
        let id = self
            .find(Role::TextField, field)
            .with_context(|| format!("no {field}"))?;
        self.ui
            .perform(id, &UiAction::TypeText { text: text.into() })?;
        Ok(())
    }

    fn create(&mut self, title: &str) -> anyhow::Result<()> {
        self.type_into("New chat title", title)?;
        self.press("New chat")?;
        self.commands.recv_timeout(Duration::from_secs(5))?;
        self.wait_for(Role::Button, "Tasks")
    }
}

#[test]
fn adds_completes_edits_deletes_and_keeps_tasks_per_chat() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut window = Window::launch(directory.path())?;
    window.create("First")?;

    window.press("Tasks")?;
    for title in ["write docs", "ship"] {
        window.type_into("New task", title)?;
        window.press("Add task")?;
    }
    window.click(Role::Checkbox, "Done: write docs")?;
    assert!(window.find(Role::Button, "Tasks · 1/2 done").is_some());

    window.press("Edit task ship")?;
    window.type_into("Edit task text", " it")?;
    window.press("Save")?;
    window.press("Edit task ship it")?;
    window.type_into("Edit task text", " never")?;
    window.press("Cancel")?;
    assert!(window.find(Role::Button, "Delete task ship it").is_some());

    window.press("Delete task write docs")?;
    assert!(window.find(Role::Button, "Tasks · 0/1 done").is_some());

    // Another chat starts empty.
    window.create("Second")?;
    drop(window);

    // The first chat keeps its list across a restart.
    let other = tempfile::tempdir()?;
    for name in ["list.json", "list.checklist"] {
        std::fs::copy(directory.path().join(name), other.path().join(name))?;
    }
    let ids: Vec<ConversationId> =
        serde_json::from_slice(&std::fs::read(other.path().join("list.json"))?)?;
    let first = ids.first().context("no chat")?;
    std::fs::write(
        other.path().join("list.tabs"),
        serde_json::to_vec(&serde_json::json!({ "tabs": [first], "active": first }))?,
    )?;
    let mut window = Window::launch(other.path())?;
    window.press("Chats")?;
    window.wait_for(Role::Button, "Tasks · 0/1 done")?;
    Ok(())
}
