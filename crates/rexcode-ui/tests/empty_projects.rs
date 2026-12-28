//! The sidebar's fold of empty projects, driven through the semantic tree of the
//! real views.

use std::collections::BTreeMap;
use std::path::PathBuf;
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
    frames: u8,
}

impl Desktop {
    /// Starts with the folders in `projects` listed as projects.
    fn start(daemon: Daemon, index: Index, projects: Vec<PathBuf>) -> anyhow::Result<Self> {
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || {
                let mut controller = Controller::new(daemon, index, None)?;
                for path in &projects {
                    let path = path.to_str().context("not UTF-8")?;
                    controller.change_projects(|registry| registry.add(path, ""))?;
                }
                Ok(controller)
            },
            rexcode_ui::ui::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        let mut desktop = Self {
            ui,
            timers,
            frames: 0,
        };
        desktop.tick()?;
        // The list mounts only the rows that fit, so it needs a real height.
        desktop.lay_out(Size::new(1200.0, 2000.0));
        Ok(desktop)
    }

    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

    fn lay_out(&mut self, size: Size) {
        let mut layout = view::LayoutState::new(taffy_layout::TaffyEngine::new());
        let mut text = view::TextCache::new(graphics::RecordingTextSystem);
        self.ui.set_viewport(size);
        let start = Instant::now();
        for _ in 0..4 {
            self.ui.update(start.elapsed());
            self.ui.layout(&mut layout, &mut text);
            let _ = self.ui.take_frame();
            text.finish_frame();
        }
    }

    fn nodes(&mut self) -> Vec<(SemanticId, Role, String)> {
        self.frames ^= 1;
        let size = 2000.0 + f32::from(self.frames);
        self.ui.set_viewport(Size::new(1200.0, size));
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

    fn has(&mut self, button: &str) -> bool {
        self.find(Role::Button, button).is_ok()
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

    fn create(&mut self, title: &str) -> anyhow::Result<()> {
        let field = self.find(Role::TextField, "New chat title")?;
        self.ui
            .perform(field, &UiAction::TypeText { text: title.into() })?;
        self.click("New chat")?;
        self.wait_for(&format!("Archive {title}"))
    }

    fn wait_for(&mut self, button: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.has(button) {
            ensure!(Instant::now() < deadline, "never showed {button}");
            std::thread::sleep(Duration::from_millis(5));
            self.tick()?;
        }
        Ok(())
    }
}

struct Fixture {
    state: tempfile::TempDir,
    folders: tempfile::TempDir,
}

impl Fixture {
    fn new() -> anyhow::Result<Self> {
        let fixture = Self {
            state: tempfile::tempdir()?,
            folders: tempfile::tempdir()?,
        };
        for name in ["Cobalt", "Dune"] {
            std::fs::create_dir(fixture.folders.path().join(name))?;
        }
        Ok(fixture)
    }

    fn start(&self, daemon: &Daemon) -> anyhow::Result<Desktop> {
        let projects = ["Cobalt", "Dune"]
            .map(|name| self.folders.path().join(name))
            .to_vec();
        let index = Index::new(self.state.path().join("list.json"));
        Desktop::start(daemon.clone(), index, projects)
    }
}

#[test]
fn the_fold_starts_closed_and_is_kept() -> anyhow::Result<()> {
    let (fixture, daemon) = (Fixture::new()?, Daemon::default());
    let mut desktop = fixture.start(&daemon)?;
    assert!(desktop.has("2 empty projects"));
    assert!(!desktop.has("New chat in Cobalt"));

    desktop.click("2 empty projects")?;
    assert!(desktop.has("New chat in Cobalt"));
    assert!(desktop.has("New chat in Dune"));
    drop(desktop);

    let mut desktop = fixture.start(&daemon)?;
    assert!(desktop.has("New chat in Cobalt"));
    desktop.click("2 empty projects")?;
    assert!(!desktop.has("New chat in Cobalt"));
    Ok(())
}

#[test]
fn a_project_leaves_the_fold_with_a_chat_and_returns_without() -> anyhow::Result<()> {
    let (fixture, daemon) = (Fixture::new()?, Daemon::default());
    let mut desktop = fixture.start(&daemon)?;
    desktop.click("2 empty projects")?;
    desktop.click("New chat in Cobalt")?;
    desktop.create("Ship")?;
    assert!(desktop.has("1 empty project"));
    assert!(!desktop.has("New chat in Cobalt"));
    assert!(desktop.has("New chat in Dune"));

    desktop.click("Archive Ship")?;
    assert!(desktop.has("2 empty projects"));
    assert!(desktop.has("New chat in Cobalt"));
    Ok(())
}

#[test]
fn empty_projects_can_be_hidden_and_a_search_leaves_them_out() -> anyhow::Result<()> {
    let (fixture, daemon) = (Fixture::new()?, Daemon::default());
    let mut desktop = fixture.start(&daemon)?;
    desktop.click("Hide empty projects")?;
    assert!(!desktop.has("2 empty projects"));
    desktop.click("Show empty projects")?;
    assert!(desktop.has("2 empty projects"));

    let field = desktop.find(Role::TextField, "Filter chats")?;
    desktop.ui.perform(
        field,
        &UiAction::TypeText {
            text: "none".into(),
        },
    )?;
    assert!(!desktop.has("2 empty projects"));
    Ok(())
}
