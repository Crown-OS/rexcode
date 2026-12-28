//! The links a sent message carries to the chats attached to it.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use crownui::ext::{Key, Keybind, Modifiers, NamedKey, Ui};
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::model::{Reference, compose_message};
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

fn id(number: u32) -> anyhow::Result<ConversationId> {
    Ok(format!("{number:032x}").parse()?)
}

/// Chat 1 holds a message naming chats 2, 3 and the unlisted 9.
struct Daemon;

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let Request::Subscribe {
            conversation,
            after,
            ..
        } = request
        else {
            bail!("read only");
        };
        let title = if *conversation == id(1)? {
            "Here"
        } else if *conversation == id(2)? {
            "Short chat"
        } else {
            "Ask mara@halcyon.dev"
        };
        let mut events = vec![Event::ConversationCreated {
            title: title.into(),
        }];
        if *conversation == id(1)? {
            let sent = [
                (2, "Old title"),
                (3, "Earlier"),
                (9, "Gone theo@halcyon.dev"),
            ]
            .into_iter()
            .map(|(number, title)| {
                Ok(Reference {
                    id: id(number)?,
                    title: title.into(),
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
            events.push(Event::MessageAppended {
                message_id: "0000000000000000000000000000000a".parse()?,
                text: compose_message("Waiting on you.", &sent),
            });
        }
        let events = (1..)
            .zip(events)
            .map(|(sequence, event)| EventEnvelope {
                version: PROTOCOL_VERSION,
                conversation: *conversation,
                sequence: Sequence(sequence),
                event,
            })
            .filter(|envelope| envelope.sequence > *after)
            .collect();
        Ok(Response::Replay(Replay::Events(events)))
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
    _directory: tempfile::TempDir,
}

impl Desktop {
    /// Chat 1 on screen, with the preferences written as `preferences`.
    fn start(preferences: &str) -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        index.save(&[id(1)?, id(2)?, id(3)?])?;
        let appearance = directory.path().join("appearance.json");
        std::fs::write(&appearance, preferences)?;
        let first = id(1)?;
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || {
                let mut controller = Controller::new(Daemon, index, None)?;
                controller.open(first);
                Ok(controller)
            },
            rexcode_ui::ui::Store::at(appearance),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        Ok(Self {
            ui,
            timers,
            frames: 0,
            _directory: directory,
        })
    }

    fn nodes(&mut self) -> Vec<(SemanticId, Role, String, bool)> {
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
                    found.push((id, node.role, name.clone(), node.states.disabled));
                }
                stack.extend(node.children.iter().rev().copied());
            }
        }
        found
    }

    /// The ID and disabled state of the button whose name starts with `name`.
    fn button(&mut self, name: &str) -> anyhow::Result<(SemanticId, bool)> {
        self.nodes()
            .into_iter()
            .find(|(_, role, label, _)| *role == Role::Button && label.starts_with(name))
            .map(|(id, _, _, disabled)| (id, disabled))
            .with_context(|| format!("no {name}"))
    }

    /// Ticks until `done`.
    fn wait_until(&mut self, mut done: impl FnMut(&mut Self) -> bool) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(self) {
            ensure!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(5));
            let timer = self.timers.try_recv().context("no timer is scheduled")?;
            self.ui.complete_task(timer, Box::new(()));
        }
        Ok(())
    }

    /// Ticks until every one of `buttons` is on screen.
    fn wait_for(&mut self, buttons: &[&str]) -> anyhow::Result<()> {
        self.wait_until(|desktop| buttons.iter().all(|name| desktop.button(name).is_ok()))
            .with_context(|| format!("never showed {buttons:?}"))
    }

    /// Ticks until the chat without messages has replaced the one with links.
    fn wait_for_short_chat(&mut self) -> anyhow::Result<()> {
        self.wait_until(|desktop| {
            desktop.button("Open chat ").is_err()
                && desktop
                    .nodes()
                    .iter()
                    .any(|(_, role, name, _)| *role == Role::Tab && name == "Tab: Short chat")
        })
    }
}

#[test]
fn a_listed_link_reads_the_current_title_and_opens_on_click() -> anyhow::Result<()> {
    let mut desktop = Desktop::start("{}")?;
    desktop.wait_for(&["Open chat Short chat", "Open chat Ask mara@halcyon.dev"])?;
    assert!(desktop.button("Open chat Old title").is_err());
    assert!(desktop.button("Open chat Earlier").is_err());
    assert!(
        !desktop
            .nodes()
            .iter()
            .any(|(_, _, name, _)| name.contains("rexcode-chat:")
                || name.contains("Chats attached:"))
    );

    let (link, disabled) = desktop.button("Open chat Short chat")?;
    assert!(!disabled);
    desktop.ui.perform(link, &UiAction::Click)?;
    desktop.wait_for_short_chat()
}

#[test]
fn a_listed_link_opens_from_the_keyboard() -> anyhow::Result<()> {
    let mut desktop = Desktop::start("{}")?;
    desktop.wait_for(&["Open chat Short chat"])?;
    let (link, _) = desktop.button("Open chat Short chat")?;
    desktop.ui.set_viewport(Size::new(1200.0, 900.0));
    desktop.ui.update(Duration::from_millis(16));
    desktop.ui.layout(
        &mut view::LayoutState::new(taffy_layout::TaffyEngine::new()),
        &mut view::TextCache::new(graphics::RecordingTextSystem),
    );
    desktop.ui.perform(link, &UiAction::Focus)?;
    let keybind = Keybind {
        key: Key::Named(NamedKey::Enter),
        modifiers: Modifiers::NONE,
    };
    desktop.ui.perform(link, &UiAction::PressKey { keybind })?;
    desktop.wait_for_short_chat()
}

#[test]
fn a_missing_link_keeps_the_sent_title_and_opens_nothing() -> anyhow::Result<()> {
    let mut desktop = Desktop::start("{}")?;
    let missing = "Open chat Gone theo@halcyon.dev";
    desktop.wait_for(&["Open chat Short chat", missing])?;
    let (link, disabled) = desktop.button(missing)?;
    assert!(disabled);
    // Refusing the action and ignoring it are both fine.
    let _ = desktop.ui.perform(link, &UiAction::Click);
    assert!(desktop.button(missing).is_ok(), "still in the same chat");
    Ok(())
}

#[test]
fn sent_links_mask_hidden_emails() -> anyhow::Result<()> {
    let mut desktop = Desktop::start(r#"{"hide_emails":true}"#)?;
    desktop.wait_for(&["Open chat Short chat", "Open chat Ask ", "Open chat Gone "])?;
    let links: Vec<_> = desktop
        .nodes()
        .into_iter()
        .filter(|(_, role, name, _)| *role == Role::Button && name.starts_with("Open chat "))
        .map(|(_, _, name, _)| name)
        .collect();
    assert_eq!(links.len(), 3);
    assert!(
        links
            .iter()
            .all(|name| !name.contains("mara@") && !name.contains("theo@")),
        "{links:?}"
    );
    Ok(())
}
