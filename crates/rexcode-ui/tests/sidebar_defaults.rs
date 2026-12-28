//! The list the sidebar opens with, and the compact list by project, driven
//! through the semantic tree of the real views.

use std::collections::BTreeMap;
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

/// Records created chats, each with its own history.
#[derive(Clone, Default)]
struct Daemon(Arc<Mutex<BTreeMap<ConversationId, Vec<EventEnvelope>>>>);

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut chats = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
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
                let new = chats
                    .get(conversation)
                    .into_iter()
                    .flatten()
                    .filter(|e| e.sequence > *after);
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
    flipped: bool,
}

impl Desktop {
    fn connect(daemon: Daemon, index: Index) -> anyhow::Result<Self> {
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Controller::new(daemon, index, None),
            rexcode_ui::ui::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        let mut desktop = Self {
            ui,
            timers,
            flipped: false,
        };
        desktop.tick()?;
        Ok(desktop)
    }

    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

    /// The list mounts only the rows that fit, so it needs a real height.
    fn lay_out(&mut self) {
        let mut layout = view::LayoutState::new(taffy_layout::TaffyEngine::new());
        let mut text = view::TextCache::new(graphics::RecordingTextSystem);
        // A resize is also what surely marks the semantic tree stale.
        self.flipped = !self.flipped;
        let height = if self.flipped { 2001.0 } else { 2000.0 };
        self.ui.set_viewport(Size::new(1200.0, height));
        let start = Instant::now();
        // Measured sizes reach the views on the following update.
        for _ in 0..4 {
            self.ui.update(start.elapsed());
            self.ui.layout(&mut layout, &mut text);
            let _ = self.ui.take_frame();
            text.finish_frame();
        }
    }

    /// Every named node in reading order.
    fn nodes(&mut self) -> Vec<(SemanticId, Role, String)> {
        self.lay_out();
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        let mut found = Vec::new();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if let Some(name) = &node.name {
                    found.push((id, node.role, name.trim_end().to_owned()));
                }
                stack.extend(node.children.iter().rev().copied());
            }
        }
        found
    }

    /// Where `text` first comes in reading order.
    fn place(&mut self, text: &str) -> Option<usize> {
        self.nodes().iter().position(|(_, _, name)| name == text)
    }

    fn shows(&mut self, text: &str) -> bool {
        self.place(text).is_some()
    }

    fn find(&mut self, role: Role, name: &str) -> anyhow::Result<SemanticId> {
        self.nodes()
            .into_iter()
            .find(|(_, found, label)| *found == role && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no {name}"))
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        let id = self.find(Role::Button, name)?;
        self.ui.perform(id, &UiAction::Click)?;
        Ok(())
    }

    fn wait_for(&mut self, text: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.shows(text) {
            ensure!(Instant::now() < deadline, "never showed {text}");
            std::thread::sleep(Duration::from_millis(5));
            self.tick()?;
        }
        Ok(())
    }

    fn create(&mut self, title: &str) -> anyhow::Result<()> {
        let field = self.find(Role::TextField, "New chat title")?;
        self.ui
            .perform(field, &UiAction::TypeText { text: title.into() })?;
        self.click("New chat")?;
        self.wait_for("No messages yet.")?;
        self.wait_for(title)
    }
}

#[test]
fn activity_is_on_by_default_and_the_choice_is_kept() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let daemon = Daemon::default();
    let mut desktop = Desktop::connect(daemon.clone(), index.clone())?;
    desktop.create("Parser work")?;
    desktop.click("Dashboard")?;
    assert!(!desktop.shows("No project"));

    desktop.click("Turn Activity off")?;
    assert!(desktop.shows("No project"));
    assert!(desktop.shows("Parser work"));
    drop(desktop);

    let mut desktop = Desktop::connect(daemon, index)?;
    desktop.wait_for("Parser work")?;
    assert!(desktop.shows("No project"));
    desktop.click("Turn Activity on")?;
    assert!(!desktop.shows("No project"));
    assert!(desktop.shows("Parser work"));
    Ok(())
}

#[test]
fn the_compact_list_groups_by_project_name_and_keeps_the_keys_and_archive() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let folder = tempfile::tempdir()?;
    let index = Index::new(state.path().join("list.json"));
    let daemon = Daemon::default();
    let path = folder.path().to_str().context("not UTF-8")?;
    let mut controller = Controller::new(daemon.clone(), index.clone(), None)?;
    let project = controller.change_projects(|registry| {
        let (id, _) = registry.add(path, "Aurora")?;
        registry.set_default(Some(id))?;
        Ok(id)
    })?;
    drop(controller);

    let mut desktop = Desktop::connect(daemon.clone(), index.clone())?;
    desktop.create("Tied chat")?;
    drop(desktop);
    // With no default, the next chat is of no project, and is the newer one.
    let mut controller = Controller::new(daemon.clone(), index.clone(), None)?;
    controller.change_projects(|registry| registry.set_default(None))?;
    assert!(controller.projects().get(project).is_some());
    drop(controller);

    let mut desktop = Desktop::connect(daemon, index)?;
    desktop.wait_for("Tied chat")?;
    desktop.create("Loose chat")?;
    desktop.click("Dashboard")?;
    desktop.click("Turn Activity off")?;

    let order = ["Aurora", "Tied chat", "No project", "Loose chat"]
        .map(|name| desktop.place(name).with_context(|| format!("no {name}")));
    let order = order.into_iter().collect::<anyhow::Result<Vec<_>>>()?;
    assert!(order.is_sorted(), "{order:?}");

    // The keys follow the groups, not the age of the chats.
    let from = desktop.find(Role::Button, "Dashboard")?;
    let keybind = "Ctrl+1".parse().map_err(|error| anyhow!("{error:?}"))?;
    desktop.ui.perform(from, &UiAction::PressKey { keybind })?;
    desktop.find(Role::Tab, "Tab: Tied chat")?;
    let nodes = desktop.nodes();
    let tree = desktop.ui.semantic_tree();
    assert!(nodes.iter().any(|(id, role, name)| {
        *role == Role::Tab
            && name == "Tab: Tied chat"
            && tree
                .get(*id)
                .and_then(|node| node.value.as_deref())
                .is_some_and(|value| value.contains("selected"))
    }));

    desktop.click("Dashboard")?;
    desktop.click("Archive Tied chat")?;
    assert!(!desktop.shows("Aurora"));
    assert!(desktop.shows("Loose chat"));
    desktop.click("Show archived")?;
    assert!(desktop.shows("Aurora"));
    assert!(desktop.shows("Tied chat"));
    assert!(!desktop.shows("No project"));
    Ok(())
}
