//! Hiding and showing the sidebar, driven through the semantic tree of the real
//! views.

use std::sync::mpsc;

use anyhow::{Context, anyhow, bail};
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::{Request, Response};
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

struct Offline;

impl Transport for Offline {
    fn send(&self, _request: &Request) -> anyhow::Result<Response> {
        bail!("daemon offline")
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
    frames: u8,
    _directory: tempfile::TempDir,
}

impl Desktop {
    fn start() -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Controller::new(Offline, index, None),
            rexcode_ui::ui::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        ui.complete_task(timers.try_recv()?, Box::new(()));
        Ok(Self {
            ui,
            frames: 0,
            _directory: directory,
        })
    }

    fn find(&mut self, role: Role, name: &str) -> Option<SemanticId> {
        // Without frames, a resize is what marks the semantic tree stale.
        self.frames ^= 1;
        let size = 800.0 + f32::from(self.frames);
        self.ui.set_viewport(Size::new(size, size));
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            let node = tree.get(id)?;
            if node.role == role && node.name.as_deref() == Some(name) {
                return Some(id);
            }
            stack.extend(node.children.iter().copied());
        }
        None
    }

    fn has(&mut self, role: Role, name: &str) -> bool {
        self.find(role, name).is_some()
    }

    fn perform(&mut self, role: Role, name: &str, action: &UiAction) -> anyhow::Result<()> {
        let id = self
            .find(role, name)
            .with_context(|| format!("no {name}"))?;
        self.ui.perform(id, action)?;
        Ok(())
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        self.perform(Role::Button, name, &UiAction::Click)
    }

    /// Presses the sidebar shortcut with `name` as the focused button.
    fn shortcut(&mut self, name: &str) -> anyhow::Result<()> {
        let keybind = "Ctrl+B".parse().map_err(|error| anyhow!("{error:?}"))?;
        self.perform(Role::Button, name, &UiAction::PressKey { keybind })
    }
}

#[test]
fn hiding_removes_the_sidebar_on_every_screen() -> anyhow::Result<()> {
    let mut desktop = Desktop::start()?;
    assert!(desktop.has(Role::TextField, "New chat title"));

    desktop.click("Hide sidebar")?;
    assert!(desktop.has(Role::Button, "Show sidebar"));
    // The screens stay reachable from the header.
    for screen in ["Files", "Chats", "Dashboard"] {
        desktop.click(screen)?;
        assert!(!desktop.has(Role::TextField, "New chat title"), "{screen}");
        assert!(!desktop.has(Role::TextField, "Filter chats"), "{screen}");
        assert!(!desktop.has(Role::Button, "Appearance"), "{screen}");
        assert!(desktop.has(Role::Button, "Show sidebar"), "{screen}");
    }
    Ok(())
}

#[test]
fn showing_restores_the_sidebar_as_it_was_left() -> anyhow::Result<()> {
    let mut desktop = Desktop::start()?;
    let text = "parser".to_owned();
    desktop.perform(
        Role::TextField,
        "Filter chats",
        &UiAction::TypeText { text },
    )?;

    desktop.shortcut("Hide sidebar")?;
    assert!(!desktop.has(Role::TextField, "Filter chats"));
    desktop.click("Files")?;
    desktop.shortcut("Show sidebar")?;

    assert!(desktop.has(Role::Button, "Hide sidebar"));
    assert!(desktop.has(Role::TextField, "New chat title"));
    // Only offered while the filter still holds text.
    assert!(desktop.has(Role::Button, "Clear search"));
    Ok(())
}
