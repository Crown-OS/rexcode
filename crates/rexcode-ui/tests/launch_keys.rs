//! Where a returning user lands, and who has the keyboard when they do.
//! Launches the real views again on the same state directory.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail, ensure};
use crownui::ext::{Ui, WindowEvent};
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

const FIRST: &str = "00000000000000000000000000000001";
const SECOND: &str = "00000000000000000000000000000002";
const GONE: &str = "00000000000000000000000000000003";

/// Titles each chat after the last digit of its ID and counts submissions.
struct Daemon(Arc<AtomicUsize>);

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let Request::Subscribe {
            conversation,
            after,
            ..
        } = request
        else {
            self.0.fetch_add(1, Ordering::SeqCst);
            bail!("read only")
        };
        let id = conversation.to_string();
        let event = EventEnvelope {
            version: PROTOCOL_VERSION,
            conversation: *conversation,
            sequence: Sequence(1),
            event: Event::ConversationCreated {
                title: format!("Chat {}", &id[id.len() - 1..]),
            },
        };
        let events = if *after < event.sequence {
            vec![event]
        } else {
            Vec::new()
        };
        Ok(Response::Replay(Replay::Events(events)))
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
    submitted: Arc<AtomicUsize>,
    frames: u8,
}

impl Window {
    /// Launches and runs the first tick only, which connects.
    fn launch(directory: &Path) -> anyhow::Result<Self> {
        let index = Index::new(directory.join("list.json"));
        let submitted = Arc::new(AtomicUsize::new(0));
        let daemon = Daemon(submitted.clone());
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Controller::new(daemon, index, None),
            rexcode_ui::ui::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        let mut window = Self {
            ui,
            timers,
            submitted,
            frames: 0,
        };
        window.tick()?;
        window.ui.set_viewport(Size::new(1200.0, 900.0));
        window.ui.update(Duration::from_millis(16));
        window.ui.layout(
            &mut view::LayoutState::new(taffy_layout::TaffyEngine::new()),
            &mut view::TextCache::new(graphics::RecordingTextSystem),
        );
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

    fn act(&mut self, role: Role, name: &str, action: &UiAction) -> anyhow::Result<()> {
        let id = self
            .find(role, name)
            .with_context(|| format!("no {name}"))?;
        self.ui.perform(id, action)?;
        Ok(())
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        self.act(Role::Button, name, &UiAction::Click)
    }

    fn composer_focused(&mut self) -> bool {
        let composer = self.find(Role::TextField, "Message");
        composer.is_some() && self.ui.focused_semantic_id() == composer
    }

    /// Types one key into whatever has the keyboard. The button is only where
    /// the action is sent from, so this moves no focus.
    fn key(&mut self, key: &str) -> anyhow::Result<()> {
        let keybind = key.parse().map_err(|error| anyhow!("{error:?}"))?;
        self.act(Role::Button, "Chats", &UiAction::PressKey { keybind })
    }

    fn draft(&mut self) -> anyhow::Result<String> {
        let id = self
            .find(Role::TextField, "Message")
            .context("no composer")?;
        let node = self.ui.semantic_tree().get(id).context("no composer")?;
        Ok(node.value.clone().unwrap_or_default())
    }
}

/// Two chats and tabs as saved before the screen was recorded.
fn old_state(directory: &Path) -> anyhow::Result<()> {
    std::fs::write(
        directory.join("list.json"),
        serde_json::to_vec(&[FIRST, SECOND])?,
    )?;
    std::fs::write(
        directory.join("list.tabs"),
        serde_json::to_vec(&serde_json::json!({
            "tabs": [FIRST, SECOND],
            "active": FIRST,
        }))?,
    )?;
    Ok(())
}

fn saved(directory: &Path) -> anyhow::Result<serde_json::Value> {
    Ok(serde_json::from_slice(&std::fs::read(
        directory.join("list.tabs"),
    )?)?)
}

#[test]
fn the_chat_left_on_is_restored_with_the_keys() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    old_state(directory.path())?;

    // An older file opens on the Dashboard.
    let mut window = Window::launch(directory.path())?;
    assert!(window.find(Role::TextField, "Message").is_none());
    window.wait_for(Role::Tab, "Tab: Chat 1")?;
    window.click("Chats")?;
    assert!(window.composer_focused());
    drop(window);
    assert_eq!(saved(directory.path())?["on_chats"], true);

    let mut window = Window::launch(directory.path())?;
    assert!(window.composer_focused(), "not from the first frame");
    window.wait_for(Role::Tab, "Tab: Chat 1")?;
    assert!(window.composer_focused());
    // The placeholder screen before the restore is not somewhere to go back to.
    assert!(window.click("Back").is_err());

    window.ui.handle_event(&WindowEvent::Focused(false));
    window.ui.handle_event(&WindowEvent::Focused(true));
    assert!(window.composer_focused(), "lost in the background");
    window.key("h")?;
    window.key("i")?;
    assert_eq!(window.draft()?, "hi");

    assert_eq!(window.submitted.load(Ordering::SeqCst), 0);
    drop(window);
    assert_eq!(saved(directory.path())?["active"], FIRST);
    Ok(())
}

#[test]
fn leaving_chats_for_the_dashboard_is_remembered() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    old_state(directory.path())?;
    let mut window = Window::launch(directory.path())?;
    window.click("Chats")?;
    window.click("Dashboard")?;
    drop(window);
    assert_eq!(saved(directory.path())?["on_chats"], false);

    let mut window = Window::launch(directory.path())?;
    window.wait_for(Role::Tab, "Tab: Chat 1")?;
    assert!(window.find(Role::TextField, "Message").is_none());
    Ok(())
}

#[test]
fn a_chat_that_is_gone_does_not_open_another() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    old_state(directory.path())?;
    std::fs::write(
        directory.path().join("list.tabs"),
        serde_json::to_vec(&serde_json::json!({
            "tabs": [GONE],
            "active": GONE,
            "on_chats": true,
        }))?,
    )?;
    let mut window = Window::launch(directory.path())?;
    assert!(window.find(Role::TextField, "Message").is_none());
    assert_eq!(window.submitted.load(Ordering::SeqCst), 0);
    Ok(())
}

#[test]
fn chats_left_with_nothing_selected_creates_no_conversation() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    old_state(directory.path())?;
    std::fs::write(
        directory.path().join("list.tabs"),
        serde_json::to_vec(&serde_json::json!({
            "tabs": [],
            "active": null,
            "on_chats": true,
        }))?,
    )?;
    let window = Window::launch(directory.path())?;
    assert_eq!(window.submitted.load(Ordering::SeqCst), 0);
    drop(window);
    let session = saved(directory.path())?;
    assert_eq!(session["on_chats"], true);
    assert_eq!(session["active"], serde_json::Value::Null);
    let chats = Index::new(directory.path().join("list.json")).load()?;
    assert_eq!(chats.len(), 2);
    Ok(())
}
