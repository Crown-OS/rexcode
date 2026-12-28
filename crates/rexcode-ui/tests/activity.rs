//! Drives the dashboard activity list and the running tray details through the
//! semantic tree, against a one-chat daemon double.

use std::sync::{Mutex, mpsc};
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

/// A message starts a turn that runs until it is interrupted.
#[derive(Default)]
struct Daemon(Mutex<Vec<EventEnvelope>>);

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut history = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
        match request {
            Request::Submit(envelope) => {
                let added = match &envelope.command {
                    Command::CreateConversation { title } => vec![Event::ConversationCreated {
                        title: title.clone(),
                    }],
                    Command::SendMessage { message_id, text } => vec![
                        Event::CommandAccepted {
                            command_id: envelope.id,
                            command: envelope.command.clone(),
                        },
                        Event::MessageAppended {
                            message_id: *message_id,
                            text: text.clone(),
                        },
                    ],
                    Command::Interrupt { target } => vec![Event::OutcomeRecorded {
                        command_id: *target,
                        outcome: Outcome::Cancelled,
                    }],
                    _ => Vec::new(),
                };
                for event in added {
                    let sequence = Sequence(history.len() as u64 + 1);
                    history.push(EventEnvelope {
                        version: PROTOCOL_VERSION,
                        conversation: envelope.conversation,
                        sequence,
                        event,
                    });
                }
                Ok(Response::Submitted(Submission::Accepted(Receipt {
                    command_id: envelope.id,
                    sequence: Sequence(history.len() as u64),
                })))
            }
            Request::Subscribe { after, .. } => Ok(Response::Replay(Replay::Events(
                history
                    .iter()
                    .filter(|e| e.sequence > *after)
                    .cloned()
                    .collect(),
            ))),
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
    /// Fires every timer now waiting.
    fn tick(&mut self) {
        let due: Vec<_> = self.timers.try_iter().collect();
        for id in due {
            self.ui.complete_task(id, Box::new(()));
        }
    }

    fn nodes(&mut self) -> Vec<(SemanticId, Role, String)> {
        // Without frames, a resize is what marks the semantic tree stale.
        self.frames ^= 1;
        let size = 900.0 + f32::from(self.frames);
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
        self.nodes().iter().any(|(_, _, name)| name == text)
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

    fn type_into(&mut self, field: &str, text: &str) -> anyhow::Result<()> {
        let id = self.find(Role::TextField, field)?;
        self.ui
            .perform(id, &UiAction::TypeText { text: text.into() })?;
        Ok(())
    }

    fn wait_for(&mut self, text: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.shows(text) {
            ensure!(Instant::now() < deadline, "never showed {text}");
            std::thread::sleep(Duration::from_millis(5));
            self.tick();
        }
        Ok(())
    }
}

#[test]
fn a_turn_opens_to_its_events_and_follows_its_outcome() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || Controller::new(Daemon::default(), index, None),
        rexcode_ui::ui::Store::in_memory(),
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));
    let mut desktop = Desktop {
        ui,
        timers,
        frames: 0,
    };
    desktop.tick();

    desktop.click("Chats")?;
    desktop.type_into("New chat title", "Alpha")?;
    desktop.click("New chat")?;
    desktop.wait_for("No messages yet.")?;
    desktop.type_into("Message", "go")?;
    desktop.click("Send")?;
    desktop.wait_for("Running (1)")?;

    desktop.click("Dashboard")?;
    desktop.click("Show activity")?;
    desktop.wait_for("Show turn in Alpha: go")?;
    assert!(!desktop.shows("Prompt"), "closed");
    desktop.click("Show turn in Alpha: go")?;
    desktop.wait_for("Prompt")?;
    assert!(desktop.shows("Running"));

    desktop.click("Running (1)")?;
    desktop.click("Show details of Alpha")?;
    desktop.find(Role::Button, "Hide details of Alpha")?;
    desktop.click("Interrupt Alpha")?;
    desktop.wait_for("Cancelled")?;
    assert!(desktop.shows("Alpha · Cancelled"));
    assert!(!desktop.shows("Running"));

    desktop.click("Hide turn in Alpha: go")?;
    assert!(!desktop.shows("Prompt"));
    Ok(())
}
