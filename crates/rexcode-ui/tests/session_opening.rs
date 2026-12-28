//! A chat that is here opens at once. A skeleton appears only for one that is
//! still on its way after a moment.

use std::collections::{BTreeMap, BTreeSet};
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

const SKELETON: &str = "Loading chat";
const EMPTY: &str = "No messages yet.";

/// Creates chats. Their histories can be read unless it is `down`.
#[derive(Clone, Default)]
struct Daemon {
    chats: Arc<Mutex<BTreeMap<ConversationId, Vec<EventEnvelope>>>>,
    down: bool,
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
                ensure!(!self.down, "daemon is down");
                let events = chats.entry(*conversation).or_default();
                let new = events.iter().filter(|e| e.sequence > *after);
                Ok(Response::Replay(Replay::Events(new.cloned().collect())))
            }
        }
    }
}

/// Holds every timer until the test lets its time pass.
struct Timers {
    spawned: mpsc::Sender<TaskId>,
    cancelled: mpsc::Sender<TaskId>,
}

impl TaskExecutor for Timers {
    fn spawn(&mut self, id: TaskId, _future: TaskFuture) {
        let _ = self.spawned.send(id);
    }

    fn cancel(&mut self, id: TaskId) {
        let _ = self.cancelled.send(id);
    }
}

struct Desktop {
    ui: Ui,
    spawned: mpsc::Receiver<TaskId>,
    cancelled: mpsc::Receiver<TaskId>,
    frames: u8,
    _directory: tempfile::TempDir,
}

impl Desktop {
    fn start(daemon: Daemon) -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Controller::new(daemon, index, None),
            rexcode_ui::ui::Store::in_memory(),
        ));
        let (spawn, spawned) = mpsc::channel();
        let (cancel, cancelled) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers {
            spawned: spawn,
            cancelled: cancel,
        }));
        let mut desktop = Self {
            ui,
            spawned,
            cancelled,
            frames: 0,
            _directory: directory,
        };
        desktop.pass();
        desktop.click(Role::Button, "Chats")?;
        Ok(desktop)
    }

    /// The timers started since the last call.
    fn started(&mut self) -> Vec<TaskId> {
        self.spawned.try_iter().collect()
    }

    fn fire(&mut self, timers: &[TaskId]) {
        for id in timers {
            self.ui.complete_task(*id, Box::new(()));
        }
    }

    /// Lets every waiting timer run out.
    fn pass(&mut self) {
        let waiting = self.started();
        self.fire(&waiting);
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

    fn shows(&mut self, name: &str) -> bool {
        self.nodes().iter().any(|(_, _, found)| found == name)
    }

    fn find(&mut self, role: Role, name: &str) -> anyhow::Result<SemanticId> {
        self.nodes()
            .into_iter()
            .rfind(|(_, found, label)| *found == role && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no {name}"))
    }

    fn click(&mut self, role: Role, name: &str) -> anyhow::Result<()> {
        let id = self.find(role, name)?;
        self.ui.perform(id, &UiAction::Click)?;
        Ok(())
    }

    fn create(&mut self, title: &str) -> anyhow::Result<()> {
        let field = self.find(Role::TextField, "New chat title")?;
        self.ui
            .perform(field, &UiAction::TypeText { text: title.into() })?;
        self.click(Role::Button, "New chat")
    }

    fn wait_for(&mut self, name: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.shows(name) {
            ensure!(Instant::now() < deadline, "never showed {name}");
            std::thread::sleep(Duration::from_millis(5));
            self.pass();
        }
        Ok(())
    }
}

#[test]
fn a_slow_chat_is_blank_and_then_shows_a_skeleton() -> anyhow::Result<()> {
    let mut desktop = Desktop::start(Daemon::default())?;
    // The window's own tick is held back, so the history cannot arrive.
    let tick = desktop.started();
    desktop.create("Slow")?;
    assert!(!desktop.shows(SKELETON));
    assert!(!desktop.shows(EMPTY));
    assert!(!desktop.shows("Waiting for the daemon…"));

    desktop.pass();
    assert!(desktop.shows(SKELETON));
    desktop.fire(&tick);
    desktop.wait_for(EMPTY)?;
    assert!(!desktop.shows(SKELETON));
    Ok(())
}

#[test]
fn switching_chats_cancels_the_timer_of_the_one_left() -> anyhow::Result<()> {
    let mut desktop = Desktop::start(Daemon::default())?;
    desktop.started();
    desktop.create("First")?;
    let first = desktop.started();
    desktop.create("Second")?;
    let second = desktop.started();
    desktop.ui.update(Duration::from_millis(16));

    let cancelled: BTreeSet<u64> = desktop.cancelled.try_iter().map(|id| id.0).collect();
    assert!(first.iter().any(|id| cancelled.contains(&id.0)));
    desktop.fire(&first);
    assert!(!desktop.shows(SKELETON));
    desktop.fire(&second);
    assert!(desktop.shows(SKELETON));
    Ok(())
}

#[test]
fn a_chat_already_here_opens_without_a_skeleton() -> anyhow::Result<()> {
    let mut desktop = Desktop::start(Daemon::default())?;
    for title in ["First", "Second"] {
        desktop.create(title)?;
        desktop.wait_for(&format!("Tab: {title}"))?;
        desktop.wait_for(EMPTY)?;
    }
    for title in ["First", "Second", "First"] {
        desktop.click(Role::Tab, &format!("Tab: {title}"))?;
        assert!(desktop.shows(EMPTY));
        assert!(!desktop.shows(SKELETON));
        desktop.pass();
        assert!(!desktop.shows(SKELETON));
    }
    Ok(())
}

#[test]
fn a_history_that_cannot_be_read_shows_why_instead() -> anyhow::Result<()> {
    let mut desktop = Desktop::start(Daemon {
        down: true,
        ..Daemon::default()
    })?;
    desktop.create("Unreachable")?;
    desktop.wait_for("Not up to date: daemon is down")?;
    assert!(!desktop.shows(SKELETON));
    assert!(desktop.shows("Waiting for the daemon…"));
    Ok(())
}
