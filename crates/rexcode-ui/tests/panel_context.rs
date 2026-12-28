//! The file open in Files and the chats shown beside one, attached to the main
//! and side drafts through the semantic tree of the real views.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, ensure};
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::model::split_message;
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

#[derive(Clone, Default)]
struct Daemon(Arc<Mutex<HashMap<ConversationId, Vec<EventEnvelope>>>>);

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut histories = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
        match request {
            Request::Submit(submitted) => {
                let conversation = submitted.conversation;
                let events = histories.entry(conversation).or_default();
                let mut append = |event| {
                    events.push(EventEnvelope {
                        version: PROTOCOL_VERSION,
                        conversation,
                        sequence: Sequence(events.len() as u64 + 1),
                        event,
                    });
                };
                match &submitted.command {
                    Command::CreateConversation { title } => {
                        append(Event::ConversationCreated {
                            title: title.clone(),
                        });
                    }
                    Command::SendMessage { message_id, text } => {
                        append(Event::CommandAccepted {
                            command_id: submitted.id,
                            command: submitted.command.clone(),
                        });
                        append(Event::MessageAppended {
                            message_id: *message_id,
                            text: text.clone(),
                        });
                    }
                    _ => {}
                }
                Ok(Response::Submitted(Submission::Accepted(Receipt {
                    command_id: submitted.id,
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

impl Daemon {
    /// The ID of a chat and the messages the user sent to it.
    fn chat(&self, title: &str) -> anyhow::Result<(ConversationId, Vec<String>)> {
        let histories = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
        let (id, events) = histories
            .iter()
            .find(|(_, events)| {
                events.iter().any(
                    |e| matches!(&e.event, Event::ConversationCreated { title: t } if t == title),
                )
            })
            .with_context(|| format!("no chat {title}"))?;
        let sent = events
            .iter()
            .filter_map(|e| match &e.event {
                Event::MessageAppended { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        Ok((*id, sent))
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
    daemon: Daemon,
    _directory: tempfile::TempDir,
}

impl Desktop {
    /// Beta is the main chat and Alpha is beside it.
    fn open() -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        let project = directory.path().join("project");
        std::fs::create_dir(&project)?;
        std::fs::write(project.join("notes.md"), "private words")?;
        std::fs::write(project.join("long.txt"), "more words")?;
        let index = Index::new(directory.path().join("list.json"));
        let daemon = Daemon::default();
        let transport = daemon.clone();
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Ok(Controller::new(transport, index, None)?.with_project(project)),
            rexcode_ui::ui::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        let mut desktop = Self {
            ui,
            timers,
            frames: 0,
            daemon,
            _directory: directory,
        };
        desktop.tick()?;
        desktop.click("Chats")?;
        for title in ["Alpha", "Beta"] {
            let field = desktop.find(Role::TextField, "New chat title")?;
            let action = UiAction::TypeText { text: title.into() };
            desktop.ui.perform(field, &action)?;
            desktop.click("New chat")?;
            desktop.wait_until(title, |d| {
                let names = d.nodes();
                let shows = |text| names.iter().any(|(_, _, name)| name.trim_end() == text);
                shows("No messages yet.") && shows(title)
            })?;
        }
        desktop.click_when_offered("Open Alpha alongside")?;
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
        let size = 1600.0 + f32::from(self.frames);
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

    fn find(&mut self, role: Role, name: &str) -> anyhow::Result<SemanticId> {
        self.nodes()
            .into_iter()
            .find(|(_, found, label)| *found == role && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no {name}"))
    }

    fn offers(&mut self, button: &str) -> bool {
        self.find(Role::Button, button).is_ok()
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        let id = self.find(Role::Button, name)?;
        self.ui.perform(id, &UiAction::Click)?;
        Ok(())
    }

    fn click_when_offered(&mut self, name: &str) -> anyhow::Result<()> {
        self.wait_until(name, |d| d.offers(name))?;
        self.click(name)
    }

    fn wait_until(
        &mut self,
        what: &str,
        mut done: impl FnMut(&mut Self) -> bool,
    ) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(self) {
            ensure!(
                Instant::now() < deadline,
                "never {what} {:?}",
                self.nodes().into_iter().map(|n| n.2).collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(5));
            self.tick()?;
        }
        Ok(())
    }

    /// Opens `file` in Files and comes back to the chats.
    fn view_file(&mut self, file: &str) -> anyhow::Result<()> {
        self.click("Files")?;
        self.click_when_offered(file)?;
        self.click("Chats")?;
        let offer = format!("Attach open file {file}");
        self.wait_until(&offer, |d| d.offers(&offer))
    }
}

#[test]
fn the_main_draft_takes_the_file_now_open_and_sends_nothing_itself() -> anyhow::Result<()> {
    let mut desktop = Desktop::open()?;
    assert!(!desktop.offers("Attach open file notes.md"), "none is open");

    desktop.view_file("notes.md")?;
    desktop.view_file("long.txt")?;
    assert!(!desktop.offers("Attach open file notes.md"), "stale offer");
    desktop.click("Attach open file long.txt")?;
    assert!(desktop.offers("Remove attached file long.txt"));
    assert!(!desktop.offers("Remove attached file long.txt in Alpha"));
    assert!(desktop.daemon.chat("Beta")?.1.is_empty());

    desktop.click("Send")?;
    desktop.wait_until("sent", |d| {
        d.daemon.chat("Beta").is_ok_and(|c| !c.1.is_empty())
    })?;
    let sent = desktop.daemon.chat("Beta")?.1;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].trim_end(), "[@long.txt](long.txt)");
    Ok(())
}

#[test]
fn a_side_draft_takes_the_open_file_and_a_shown_chat() -> anyhow::Result<()> {
    let mut desktop = Desktop::open()?;
    desktop.view_file("notes.md")?;
    let chip = "Remove attached chat Beta in Alpha";

    desktop.click("Attach file to Alpha")?;
    desktop.click_when_offered("Attach open file notes.md to Alpha")?;
    assert!(desktop.offers("Remove attached file notes.md in Alpha"));
    assert!(!desktop.offers("Remove attached file notes.md"));

    desktop.click("Attach file to Alpha")?;
    desktop.click_when_offered("Attach chat Beta to Alpha")?;
    desktop.click(chip)?;
    assert!(!desktop.offers(chip));
    desktop.click("Attach file to Alpha")?;
    desktop.click_when_offered("Attach chat Beta to Alpha")?;
    assert!(desktop.offers(chip));
    assert!(desktop.daemon.chat("Alpha")?.1.is_empty());

    desktop.click("Send to Alpha")?;
    desktop.wait_until("sent", |d| {
        d.daemon.chat("Alpha").is_ok_and(|c| !c.1.is_empty())
    })?;
    let sent = desktop.daemon.chat("Alpha")?.1;
    let (body, references) = split_message(&sent[0]);
    assert_eq!(body.trim_end(), "[@notes.md](notes.md)");
    assert_eq!(
        references.iter().map(|r| r.id).collect::<Vec<_>>(),
        [desktop.daemon.chat("Beta")?.0]
    );
    desktop.wait_until("cleared", |d| !d.offers(chip))?;
    assert!(desktop.daemon.chat("Beta")?.1.is_empty());
    Ok(())
}

#[test]
fn the_main_draft_combines_an_open_file_and_a_side_chat() -> anyhow::Result<()> {
    let mut desktop = Desktop::open()?;
    desktop.view_file("notes.md")?;
    desktop.click("Attach open file notes.md")?;
    desktop.click("Attach chat")?;
    desktop.click_when_offered("Attach Alpha")?;
    assert!(desktop.offers("Remove attached file notes.md"));
    assert!(desktop.offers("Remove attached chat Alpha"));
    assert!(!desktop.offers("Remove attached file notes.md in Alpha"));
    assert!(desktop.daemon.chat("Beta")?.1.is_empty());
    desktop.click("Send")?;
    desktop.wait_until("sent", |d| {
        d.daemon.chat("Beta").is_ok_and(|c| !c.1.is_empty())
    })?;
    let sent = desktop.daemon.chat("Beta")?.1;
    assert_eq!(sent.len(), 1);
    let (body, references) = split_message(&sent[0]);
    assert_eq!(body.trim_end(), "[@notes.md](notes.md)");
    assert_eq!(
        references.iter().map(|r| r.id).collect::<Vec<_>>(),
        [desktop.daemon.chat("Alpha")?.0]
    );
    assert!(desktop.daemon.chat("Alpha")?.1.is_empty());
    Ok(())
}
