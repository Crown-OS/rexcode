//! The docked terminal panel: opening, resizing, closing and returning after a
//! restart. Nothing here reaches a terminal server.

use std::path::Path;
use std::sync::mpsc;

use anyhow::Context;
use crownui::ext::Ui;
use crownui::prelude::{Role, Size};
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;
use semantics::{SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

struct Offline;

impl Transport for Offline {
    fn send(
        &self,
        _request: &rexcode_protocol::Request,
    ) -> anyhow::Result<rexcode_protocol::Response> {
        anyhow::bail!("daemon offline")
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
    frames: u8,
}

impl Window {
    fn launch(directory: &Path) -> anyhow::Result<Self> {
        let index = Index::new(directory.join("list.json"));
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Controller::new(Offline, index, None),
            rexcode_ui::ui::Store::at(directory.join("appearance.json")),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        ui.complete_task(timers.try_recv()?, Box::new(()));
        Ok(Self { ui, frames: 0 })
    }

    fn find(&mut self, name: &str) -> Option<(SemanticId, String)> {
        self.find_where(name, None)
    }

    /// The node called `name`, of the given role if any.
    fn find_where(&mut self, name: &str, role: Option<Role>) -> Option<(SemanticId, String)> {
        // Without frames, a resize is what marks the semantic tree stale.
        self.frames ^= 1;
        let size = 1400.0 + f32::from(self.frames);
        self.ui.set_viewport(Size::new(size, size));
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<_> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            let node = tree.get(id)?;
            if node.name.as_deref() == Some(name) && role.is_none_or(|role| node.role == role) {
                return Some((id, node.value.clone().unwrap_or_default()));
            }
            stack.extend(node.children.iter().copied());
        }
        None
    }

    fn act(&mut self, name: &str, action: &UiAction) -> anyhow::Result<()> {
        // A heading can share its name with the button that is meant.
        let role = matches!(action, UiAction::Click).then_some(Role::Button);
        let (id, _) = self
            .find_where(name, role)
            .with_context(|| format!("no {name}"))?;
        self.ui.perform(id, action)?;
        Ok(())
    }

    fn press(&mut self, name: &str, keys: &str) -> anyhow::Result<()> {
        let keybind = keys.parse().map_err(|error| anyhow::anyhow!("{error:?}"))?;
        self.act(name, &UiAction::PressKey { keybind })
    }

    fn width(&mut self) -> Option<String> {
        self.find("Resize terminal panel").map(|(_, value)| value)
    }
}

#[test]
fn opens_beside_the_chats_resizes_closes_and_returns() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut window = Window::launch(directory.path())?;
    assert_eq!(window.width(), None);

    // From the dashboard, the button goes to the chats.
    window.act("Show terminal panel", &UiAction::Click)?;
    assert!(window.find("Terminal screen").is_some());
    assert_eq!(window.width().as_deref(), Some("420"));

    window.act("Resize terminal panel", &UiAction::Focus)?;
    window.press("Resize terminal panel", "ArrowLeft")?;
    assert_eq!(window.width().as_deref(), Some("436"));

    window.act("Close terminal panel", &UiAction::Click)?;
    assert_eq!(window.width(), None);

    window.press("Show terminal panel", "Ctrl+`")?;
    assert_eq!(window.width().as_deref(), Some("436"));
    // It stays with the chats, and is not doubled on the Terminal page.
    window.act("Terminal", &UiAction::Click)?;
    assert_eq!(window.width(), None);
    assert!(window.find("Terminal screen").is_some());
    drop(window);

    let mut window = Window::launch(directory.path())?;
    window.act("Chats", &UiAction::Click)?;
    assert_eq!(window.width().as_deref(), Some("436"));
    window.press("Hide terminal panel", "Ctrl+`")?;
    assert_eq!(window.width(), None);
    drop(window);

    let mut window = Window::launch(directory.path())?;
    window.act("Chats", &UiAction::Click)?;
    assert_eq!(window.width(), None);
    Ok(())
}
