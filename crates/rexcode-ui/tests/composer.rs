//! Drives the composer without a window, through the semantic tree.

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

/// Accepts every command and records it.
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

    fn find(&mut self, role: Role, name: &str) -> anyhow::Result<SemanticId> {
        self.nodes()
            .into_iter()
            .find(|(_, found, label)| *found == role && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no {name}"))
    }

    fn act(&mut self, role: Role, name: &str, action: &UiAction) -> anyhow::Result<()> {
        let id = self.find(role, name)?;
        self.ui.perform(id, action)?;
        Ok(())
    }

    fn type_into(&mut self, field: &str, text: &str) -> anyhow::Result<()> {
        let action = UiAction::TypeText { text: text.into() };
        self.act(Role::TextField, field, &action)
    }

    fn press(&mut self, key: &str) -> anyhow::Result<()> {
        let keybind = key.parse().map_err(|error| anyhow!("{error:?}"))?;
        self.act(Role::TextField, "Message", &UiAction::PressKey { keybind })
    }

    fn focused(&mut self) -> anyhow::Result<bool> {
        let id = self.find(Role::TextField, "Message")?;
        Ok(self.ui.focused_semantic_id() == Some(id))
    }
}

#[test]
fn the_count_follows_the_draft_and_expanding_keeps_the_keyboard() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let daemon = Daemon {
        events: Default::default(),
    };
    let store = rexcode_ui::ui::Store::in_memory();
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || Controller::new(daemon, index, None),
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
    desktop.type_into("New chat title", "Counting")?;
    desktop.act(Role::Button, "New chat", &UiAction::Click)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !desktop.shows("No messages yet.") {
        ensure!(Instant::now() < deadline, "the chat never appeared");
        std::thread::sleep(Duration::from_millis(5));
        desktop.tick()?;
    }
    assert!(!desktop.shows("character"));

    desktop.type_into("Message", "héllo")?;
    assert!(desktop.shows("5 characters"));
    assert!(!desktop.shows("lines"));

    desktop.press("Shift+Enter")?;
    desktop.type_into("Message", "you")?;
    assert!(desktop.shows("9 characters · 2 lines"));
    assert!(desktop.focused()?);

    desktop.press("Ctrl+A")?;
    desktop.press("Backspace")?;
    assert!(!desktop.shows("character"));
    assert!(desktop.focused()?);
    Ok(())
}
