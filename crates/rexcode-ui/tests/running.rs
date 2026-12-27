//! Drives the running tray through the semantic tree, against a daemon double
//! that keeps a separate history for each chat.

use std::collections::HashMap;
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
struct Daemon {
    events: Mutex<HashMap<ConversationId, Vec<EventEnvelope>>>,
    interrupts: mpsc::Sender<(ConversationId, CommandId)>,
}

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut histories = self.events.lock().map_err(|_| anyhow!("poisoned"))?;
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
                    Command::Interrupt { target } => {
                        self.interrupts.send((envelope.conversation, *target))?;
                        vec![Event::OutcomeRecorded {
                            command_id: *target,
                            outcome: Outcome::Cancelled,
                        }]
                    }
                    _ => Vec::new(),
                };
                let events = histories.entry(envelope.conversation).or_default();
                for event in added {
                    let sequence = Sequence(events.len() as u64 + 1);
                    events.push(EventEnvelope {
                        version: PROTOCOL_VERSION,
                        conversation: envelope.conversation,
                        sequence,
                        event,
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
                let events = histories.get(conversation).into_iter().flatten();
                let new = events.filter(|e| e.sequence > *after).cloned().collect();
                Ok(Response::Replay(Replay::Events(new)))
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
            self.tick()?;
        }
        Ok(())
    }

    fn start_turn(&mut self, title: &str) -> anyhow::Result<()> {
        self.type_into("New chat title", title)?;
        self.click("New chat")?;
        self.wait_for("No messages yet.")?;
        self.type_into("Message", "go")?;
        self.click("Send")?;
        self.wait_for("Assistant is working…")
    }
}

#[test]
fn lists_working_chats_jumps_and_interrupts_in_place() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let (interrupts, interrupted) = mpsc::channel();
    let daemon = Daemon {
        events: Mutex::new(HashMap::new()),
        interrupts,
    };
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || Controller::new(daemon, index, None),
        rexcode_ui::ui::Store::in_memory(),
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));
    let mut desktop = Desktop {
        ui,
        timers,
        frames: 0,
    };
    desktop.tick()?;
    assert!(!desktop.shows("Running ("), "nothing is running yet");

    desktop.click("Chats")?;
    desktop.start_turn("Alpha")?;
    desktop.start_turn("Beta")?;
    desktop.wait_for("Running (2)")?;
    assert!(desktop.find(Role::Button, "Open Alpha").is_err(), "folded");

    desktop.click("Running (2)")?;
    desktop.find(Role::Button, "Open Alpha")?;
    desktop.find(Role::Button, "Open Beta")?;

    // Interrupting a chat that is not selected moves neither chat nor screen.
    desktop.click("Dashboard")?;
    desktop.click("Interrupt Alpha")?;
    assert!(desktop.shows("No run loaded"));
    let (alpha, _) = interrupted.recv_timeout(Duration::from_secs(5))?;
    desktop.wait_for("Running (1)")?;
    assert!(desktop.find(Role::Button, "Open Alpha").is_err());

    // Beta is still the selected chat.
    desktop.click("Chats")?;
    desktop.wait_for("Assistant is working…")?;

    desktop.click("Dashboard")?;
    desktop.click("Open Beta")?;
    assert!(!desktop.shows("No run loaded"));
    desktop.click("Interrupt Beta")?;
    let (beta, _) = interrupted.recv_timeout(Duration::from_secs(5))?;
    assert_ne!(alpha, beta);

    // An open tray stays when the last turn ends, and goes once folded.
    desktop.wait_for("Nothing is running")?;
    desktop.click("Running (0)")?;
    assert!(!desktop.shows("Running ("));
    assert!(!desktop.shows("Nothing is running"));
    Ok(())
}
