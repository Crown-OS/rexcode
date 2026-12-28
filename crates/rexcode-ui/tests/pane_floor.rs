//! The sidebar making room for side by side chat panes, in a laid out window.

use std::num::NonZeroU128;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Context;
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

fn chat(number: u128) -> ConversationId {
    ConversationId::new(NonZeroU128::MIN.saturating_add(number))
}

/// Two chats, each holding only its title.
struct Daemon;

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let Request::Subscribe {
            conversation,
            after,
            ..
        } = request
        else {
            anyhow::bail!("nothing is submitted");
        };
        let number = u128::from(*conversation != chat(0));
        let created = EventEnvelope {
            version: PROTOCOL_VERSION,
            conversation: *conversation,
            sequence: Sequence(1),
            event: Event::ConversationCreated {
                title: format!("Pane {number}"),
            },
        };
        let events = (created.sequence > *after).then_some(created);
        Ok(Response::Replay(Replay::Events(
            events.into_iter().collect(),
        )))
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
    layout: view::LayoutState<taffy_layout::TaffyEngine>,
    text: view::TextCache<graphics::RecordingTextSystem>,
    start: Instant,
    _directory: tempfile::TempDir,
}

impl Window {
    /// A window on the chats with two panes open.
    fn split(width: f32) -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        index.save(&[chat(0), chat(1)])?;
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || {
                let mut controller = Controller::new(Daemon, index, None)?;
                controller.open_beside(chat(0));
                Ok(controller)
            },
            rexcode_ui::ui::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        let mut window = Self {
            ui,
            timers,
            layout: view::LayoutState::new(taffy_layout::TaffyEngine::new()),
            text: view::TextCache::new(graphics::RecordingTextSystem),
            start: Instant::now(),
            _directory: directory,
        };
        window.resize(width);
        Ok(window)
    }

    fn settle(&mut self) {
        for _ in 0..20 {
            if let Ok(id) = self.timers.try_recv() {
                self.ui.complete_task(id, Box::new(()));
            }
            self.ui.update(self.start.elapsed());
            self.ui.layout(&mut self.layout, &mut self.text);
            let _ = self.ui.take_frame();
            self.text.finish_frame();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn resize(&mut self, width: f32) {
        self.ui.set_viewport(Size::new(width, 800.0));
        self.settle();
    }

    fn find(&mut self, role: Role, name: &str) -> Option<SemanticId> {
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if node.role == role && node.name.as_deref() == Some(name) {
                    return Some(id);
                }
                stack.extend(node.children.iter().copied());
            }
        }
        None
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        let id = self
            .find(Role::Button, name)
            .with_context(|| format!("no {name}"))?;
        self.ui.perform(id, &UiAction::Click)?;
        self.settle();
        Ok(())
    }

    fn sidebar(&mut self) -> bool {
        self.find(Role::TextField, "Filter chats").is_some()
    }
}

#[test]
fn the_sidebar_hides_for_the_panes_and_returns() -> anyhow::Result<()> {
    let mut window = Window::split(1200.0)?;
    assert!(window.sidebar());

    window.resize(900.0);
    assert!(!window.sidebar());
    assert!(window.find(Role::Button, "Show sidebar").is_some());
    window.resize(1200.0);
    assert!(window.sidebar());

    // Other screens have no panes to make room for.
    window.resize(900.0);
    window.click("Files")?;
    assert!(window.sidebar());
    window.click("Chats")?;
    assert!(!window.sidebar());

    // A chat alone leaves the sidebar where it was.
    window.click("Close pane Pane 0")?;
    assert!(window.sidebar());
    Ok(())
}

#[test]
fn resizing_keeps_what_the_user_chose() -> anyhow::Result<()> {
    let mut window = Window::split(1200.0)?;
    window.click("Hide sidebar")?;
    window.resize(900.0);
    window.resize(1200.0);
    assert!(!window.sidebar());
    window.click("Show sidebar")?;
    assert!(window.sidebar());

    // Shown despite the lack of room, until there is even less.
    window.resize(900.0);
    assert!(!window.sidebar());
    window.click("Show sidebar")?;
    assert!(window.sidebar());
    window.resize(880.0);
    assert!(!window.sidebar());
    window.resize(1200.0);
    assert!(window.sidebar());
    Ok(())
}

#[test]
fn dock_makes_room_then_releases_it() -> anyhow::Result<()> {
    let mut window = Window::split(1120.0)?;
    assert!(window.sidebar());
    window.click("Show terminal panel")?;
    assert!(!window.sidebar());
    window.resize(1500.0);
    assert!(window.sidebar());
    window.resize(1120.0);
    assert!(!window.sidebar());
    window.click("Close terminal panel")?;
    assert!(window.sidebar());
    Ok(())
}
