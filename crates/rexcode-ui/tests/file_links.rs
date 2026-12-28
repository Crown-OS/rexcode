//! A file link in an assistant reply opens the file in the Files view.

use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, ensure};
use crownui::ext::Ui;
use crownui::ext::{Key, Keybind, Modifiers, NamedKey};
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{ClipboardRequest, TaskExecutor, TaskFuture, TaskId};

const REPLY: &str = "See [the parser](src/parse.rs:2) and [a secret](../secret.rs). \
    Read [the docs](https://example.com/a.rs), not [a script](javascript:alert(1)).";
const WEB_LINK: &str = "the docs · https://example.com/a.rs";

/// Accepts every command and answers a message with [`REPLY`].
#[derive(Default)]
struct Daemon(Mutex<std::collections::BTreeMap<ConversationId, Vec<EventEnvelope>>>);

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut chats = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
        match request {
            Request::Submit(envelope) => {
                let events = chats.entry(envelope.conversation).or_default();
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
                        Event::AssistantDelta {
                            command_id: envelope.id,
                            message_id: "0000000000000000000000000000000a".parse()?,
                            text: REPLY.into(),
                        },
                    ],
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

    fn click(&mut self, role: Role, name: &str) -> anyhow::Result<()> {
        let id = self
            .nodes()
            .into_iter()
            .find(|(_, found, label)| *found == role && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no {name}"))?;
        self.ui.perform(id, &UiAction::Click)?;
        Ok(())
    }

    fn type_into(&mut self, field: &str, text: &str) -> anyhow::Result<()> {
        let id = self
            .nodes()
            .into_iter()
            .find(|(_, role, label)| *role == Role::TextField && label == field)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no {field}"))?;
        self.ui
            .perform(id, &UiAction::TypeText { text: text.into() })?;
        Ok(())
    }

    /// Ticks until some node is named exactly `name`.
    fn wait_for(&mut self, name: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.nodes().iter().any(|(_, _, found)| found == name) {
            ensure!(Instant::now() < deadline, "never showed {name}");
            std::thread::sleep(Duration::from_millis(5));
            self.tick()?;
        }
        Ok(())
    }
}

/// A desktop showing a chat answered with [`REPLY`], and its project directory.
fn replied() -> anyhow::Result<(Desktop, tempfile::TempDir)> {
    let directory = tempfile::tempdir()?;
    let project = directory.path().join("project");
    std::fs::create_dir_all(project.join("src"))?;
    std::fs::write(project.join("src/parse.rs"), "// one\nfn parse() {}\n")?;
    let index = Index::new(directory.path().join("list.json"));
    let store = rexcode_ui::ui::Store::in_memory();
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || Ok(Controller::new(Daemon::default(), index, None)?.with_project(project)),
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

    desktop.click(Role::Button, "Chats")?;
    desktop.type_into("New chat title", "Links")?;
    desktop.click(Role::Button, "New chat")?;
    desktop.wait_for("No messages yet.")?;
    desktop.type_into("Message", "where is it?")?;
    desktop.click(Role::Button, "Send")?;
    desktop.wait_for("the parser · src/parse.rs:2")?;
    Ok((desktop, directory))
}

#[test]
fn a_web_link_menu_copies_the_address() -> anyhow::Result<()> {
    let (mut desktop, _directory) = replied()?;
    desktop.wait_for(WEB_LINK)?;
    assert!(
        !desktop
            .nodes()
            .iter()
            .any(|(_, role, name)| *role == Role::Link && name.contains("script"))
    );
    let link = desktop
        .nodes()
        .into_iter()
        .find(|(_, role, name)| *role == Role::Link && name == WEB_LINK)
        .map(|(id, _, _)| id)
        .context("no web link")?;
    let keybind = Keybind {
        key: Key::Named(NamedKey::F(10)),
        modifiers: Modifiers {
            shift_key: true,
            ..Modifiers::NONE
        },
    };
    desktop.ui.perform(link, &UiAction::Focus)?;
    desktop.ui.perform(link, &UiAction::PressKey { keybind })?;
    desktop.ui.take_clipboard_requests();
    desktop.click(Role::MenuItem, "Copy link")?;
    assert!(matches!(
        desktop.ui.take_clipboard_requests().as_slice(),
        [ClipboardRequest::Copy(url)] if url == "https://example.com/a.rs"
    ));
    desktop.wait_for("Link copied.")?;
    Ok(())
}

#[test]
fn a_reply_link_opens_the_project_file() -> anyhow::Result<()> {
    let (mut desktop, _directory) = replied()?;
    assert!(
        !desktop
            .nodes()
            .iter()
            .any(|(_, role, name)| *role == Role::Link && name.contains("secret"))
    );

    desktop.click(Role::Link, "the parser · src/parse.rs:2")?;
    desktop.wait_for("./src")?;
    desktop.wait_for("src/parse.rs")?;
    Ok(())
}

#[test]
fn find_preserves_one_actionable_file_reference() -> anyhow::Result<()> {
    let (mut desktop, _directory) = replied()?;
    desktop.click(Role::Button, "Find")?;
    desktop.type_into("Find", "parser")?;
    desktop.wait_for("1 of 1")?;
    let label = "the parser · src/parse.rs:2";
    let nodes = desktop.nodes();
    let links = nodes.iter().filter(|(_, role, _)| *role == Role::Link);
    assert_eq!(
        links.clone().filter(|(_, _, name)| name == label).count(),
        1
    );
    assert!(links.clone().any(|(_, _, name)| name == WEB_LINK));
    assert!(!links.clone().any(|(_, _, name)| name.contains("secret")));
    desktop.click(Role::Link, label)?;
    desktop.wait_for("src/parse.rs")?;
    Ok(())
}
