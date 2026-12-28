//! Replying to a message quotes it in the draft, which is kept and sent.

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

const QUOTED: &str = "> Reply to Assistant: Answer text\n\n";

type Chats = Arc<Mutex<std::collections::BTreeMap<ConversationId, Vec<EventEnvelope>>>>;

/// Accepts every command and answers the first message of a chat.
#[derive(Clone)]
struct Daemon {
    chats: Chats,
    sent: mpsc::Sender<String>,
}

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut chats = self.chats.lock().map_err(|_| anyhow!("poisoned"))?;
        match request {
            Request::Submit(envelope) => {
                let events = chats.entry(envelope.conversation).or_default();
                let added = match &envelope.command {
                    Command::CreateConversation { title } => vec![Event::ConversationCreated {
                        title: title.clone(),
                    }],
                    Command::SendMessage { message_id, text } => {
                        self.sent.send(text.clone())?;
                        let mut added = vec![
                            Event::CommandAccepted {
                                command_id: envelope.id,
                                command: envelope.command.clone(),
                            },
                            Event::MessageAppended {
                                message_id: *message_id,
                                text: text.clone(),
                            },
                        ];
                        if events.len() == 1 {
                            added.push(Event::AssistantDelta {
                                command_id: envelope.id,
                                message_id: "0000000000000000000000000000000a".parse()?,
                                text: "Answer text".into(),
                            });
                        }
                        added.push(Event::OutcomeRecorded {
                            command_id: envelope.id,
                            outcome: Outcome::Succeeded,
                        });
                        added
                    }
                    _ => Vec::new(),
                };
                for event in added {
                    events.push(EventEnvelope {
                        version: PROTOCOL_VERSION,
                        conversation: envelope.conversation,
                        sequence: Sequence(events.len() as u64 + 1),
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
                let events = chats.entry(*conversation).or_default();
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
    fn start(daemon: Daemon, index: Index) -> anyhow::Result<Self> {
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Controller::new(daemon, index, None),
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
        Ok(desktop)
    }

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

    fn shows(&mut self, name: &str) -> bool {
        self.nodes().iter().any(|(_, _, found)| found == name)
    }

    /// The last such node, which in the transcript is the newest message.
    fn last(&mut self, role: Role, name: &str) -> anyhow::Result<SemanticId> {
        self.nodes()
            .into_iter()
            .rfind(|(_, found, label)| *found == role && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no {name}"))
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        let id = self.last(Role::Button, name)?;
        self.ui.perform(id, &UiAction::Click)?;
        Ok(())
    }

    fn type_into(&mut self, field: &str, text: &str) -> anyhow::Result<()> {
        let id = self.last(Role::TextField, field)?;
        self.ui
            .perform(id, &UiAction::TypeText { text: text.into() })?;
        Ok(())
    }

    fn wait_for(&mut self, name: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.shows(name) {
            ensure!(Instant::now() < deadline, "never showed {name}");
            std::thread::sleep(Duration::from_millis(5));
            self.tick()?;
        }
        Ok(())
    }
}

/// Waits until a fresh start would recover `draft`.
fn saved(daemon: &Daemon, index: &Index, draft: &str) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let controller = Controller::new(daemon.clone(), index.clone(), None)?;
        let model = controller.model();
        let chat = model.selected().and_then(|id| model.conversation(id));
        if chat.is_some_and(|chat| chat.draft() == draft) {
            return Ok(());
        }
        ensure!(Instant::now() < deadline, "the draft was not saved");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_reply_is_shown_dismissed_kept_and_sent() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let (sender, sent) = mpsc::channel();
    let daemon = Daemon {
        chats: Chats::default(),
        sent: sender,
    };
    let mut desktop = Desktop::start(daemon.clone(), index.clone())?;
    desktop.click("Chats")?;
    desktop.type_into("New chat title", "Replies")?;
    desktop.click("New chat")?;
    desktop.wait_for("No messages yet.")?;
    desktop.type_into("Message", "question")?;
    desktop.click("Send")?;
    desktop.wait_for("Answer text")?;
    assert_eq!(sent.recv_timeout(Duration::from_secs(5))?, "question");

    desktop.type_into("Message", "kept")?;
    desktop.click("Reply")?;
    assert!(desktop.shows("Replying to Assistant"));
    desktop.click("Dismiss reply")?;
    assert!(!desktop.shows("Replying to Assistant"));
    saved(&daemon, &index, "kept")?;

    desktop.click("Reply")?;
    // The caret is after the written text, not inside the quotation.
    desktop.type_into("Message", " and more")?;
    let draft = format!("{QUOTED}kept and more");
    saved(&daemon, &index, &draft)?;
    drop(desktop);

    let mut desktop = Desktop::start(daemon, index)?;
    desktop.click("Chats")?;
    desktop.wait_for("Replying to Assistant")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let id = desktop.last(Role::Button, "Send")?;
        if desktop
            .ui
            .semantic_tree()
            .get(id)
            .is_some_and(|n| !n.states.disabled)
        {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "sending the restored draft stayed disabled"
        );
        std::thread::sleep(Duration::from_millis(5));
        desktop.tick()?;
    }
    desktop.wait_for("Answer text")?;
    desktop.click("Send")?;
    assert_eq!(sent.recv_timeout(Duration::from_secs(5))?, draft);
    desktop.wait_for(&draft)?;
    assert!(!desktop.shows("Replying to Assistant"));
    Ok(())
}
