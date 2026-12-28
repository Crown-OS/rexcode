//! The bot editor, driven through the semantic tree of the real views.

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

/// Records the chats made and every other command sent.
#[derive(Clone, Default)]
struct Daemon(Arc<Mutex<Sent>>);

#[derive(Default)]
struct Sent {
    chats: BTreeMap<ConversationId, Vec<EventEnvelope>>,
    others: usize,
}

impl Daemon {
    fn counts(&self) -> anyhow::Result<(usize, usize)> {
        let sent = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
        Ok((sent.chats.len(), sent.others))
    }
}

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut sent = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
        match request {
            Request::Submit(envelope) => {
                let sequence = if let Command::CreateConversation { title } = &envelope.command {
                    let events = sent.chats.entry(envelope.conversation).or_default();
                    events.push(EventEnvelope {
                        version: PROTOCOL_VERSION,
                        conversation: envelope.conversation,
                        sequence: Sequence(events.len() as u64 + 1),
                        event: Event::ConversationCreated {
                            title: title.clone(),
                        },
                    });
                    events.len()
                } else {
                    sent.others += 1;
                    sent.chats.get(&envelope.conversation).map_or(0, Vec::len)
                };
                Ok(Response::Submitted(Submission::Accepted(Receipt {
                    command_id: envelope.id,
                    sequence: Sequence(sequence as u64),
                })))
            }
            Request::Subscribe {
                conversation,
                after,
                ..
            } => {
                let new = sent
                    .chats
                    .get(conversation)
                    .into_iter()
                    .flatten()
                    .filter(|event| event.sequence > *after);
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

    fn find(&mut self, role: Role, name: &str) -> anyhow::Result<SemanticId> {
        self.frames ^= 1;
        let height = 2000.0 + f32::from(self.frames);
        self.ui.set_viewport(Size::new(1200.0, height));
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if node.role == role && node.name.as_deref() == Some(name) {
                    return Ok(id);
                }
                stack.extend(node.children.iter().copied());
            }
        }
        Err(anyhow!("no {name}"))
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        let id = self.find(Role::Button, name)?;
        self.ui.perform(id, &UiAction::Click)?;
        Ok(())
    }

    fn type_into(&mut self, name: &str, typed: &str) -> anyhow::Result<()> {
        let id = self.find(Role::TextField, name)?;
        self.ui
            .perform(id, &UiAction::TypeText { text: typed.into() })?;
        Ok(())
    }

    fn shows_editor(&mut self) -> bool {
        self.find(Role::TextField, "SOUL.md instructions").is_ok()
    }

    /// Lets a closing dialog finish fading out.
    fn settle(&mut self) {
        let start = Instant::now();
        for frame in 0..200 {
            self.ui
                .update(start.elapsed() + Duration::from_millis(frame * 16));
            let _ = self.ui.take_frame();
        }
    }
}

#[test]
fn a_new_bot_form_is_complete_and_cancelling_makes_nothing() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let daemon = Daemon::default();
    let mut desktop = Desktop::start(daemon.clone(), Index::new(state.path().join("list.json")))?;
    assert!(!desktop.shows_editor());

    desktop.click("New bot")?;
    assert!(desktop.shows_editor());
    desktop.find(Role::TextField, "Bot name")?;
    desktop.find(Role::ComboBox, "Provider")?;
    desktop.find(Role::TextField, "Model")?;
    desktop.find(Role::TextField, "MEMORY.md memory")?;
    assert!(!desktop.shows_manage_actions());

    desktop.type_into("Bot name", "Scout")?;
    desktop.click("Cancel")?;
    desktop.settle();
    assert!(!desktop.shows_editor());
    assert_eq!(daemon.counts()?, (0, 0));

    desktop.click("New bot")?;
    assert!(desktop.shows_editor(), "it opens again after being closed");
    Ok(())
}

#[test]
fn creating_a_bot_opens_its_home_without_sending_anything_else() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let daemon = Daemon::default();
    let mut desktop = Desktop::start(daemon.clone(), Index::new(state.path().join("list.json")))?;

    desktop.click("New bot")?;
    desktop.type_into("Bot name", "Scout")?;
    desktop.type_into("SOUL.md instructions", "Look ahead.")?;
    desktop.click("Create bot")?;
    desktop.settle();
    assert!(!desktop.shows_editor());

    let deadline = Instant::now() + Duration::from_secs(5);
    while daemon.counts()?.0 == 0 {
        ensure!(Instant::now() < deadline, "the home chat was never made");
        std::thread::sleep(Duration::from_millis(5));
        desktop.tick()?;
    }
    assert_eq!(daemon.counts()?, (1, 0));
    Ok(())
}

impl Desktop {
    fn shows_manage_actions(&mut self) -> bool {
        self.find(Role::Button, "Delete bot").is_ok()
            || self.find(Role::Button, "Pause bot").is_ok()
    }
}

#[test]
fn manage_existing_bot_and_keep_its_chat_after_deletion() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let daemon = Daemon::default();
    let index = Index::new(state.path().join("list.json"));
    let mut desktop = Desktop::start(daemon.clone(), index.clone())?;
    desktop.click("New bot")?;
    desktop.type_into("Bot name", "Scout")?;
    desktop.click("Create bot")?;
    desktop.settle();
    desktop.lay_out(Size::new(1200.0, 800.0));
    desktop.click("Edit bot Scout")?;
    desktop.click("Pause bot")?;
    desktop.click("Resume bot")?;
    desktop.click("Delete bot")?;
    desktop.click("Keep bot")?;
    desktop.click("Delete bot")?;
    desktop.click("Confirm delete")?;
    desktop.settle();
    assert!(!desktop.shows_editor());
    let fresh = Controller::new(daemon, index, None)?;
    assert!(fresh.bots().is_empty());
    assert_eq!(fresh.model().conversation_ids().len(), 1);
    Ok(())
}

#[test]
fn inspector_opens_documents_and_starts_a_related_chat() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let daemon = Daemon::default();
    let index = Index::new(state.path().join("list.json"));
    let mut desktop = Desktop::start(daemon.clone(), index.clone())?;
    desktop.click("New bot")?;
    desktop.type_into("Bot name", "Scout")?;
    desktop.type_into("SOUL.md instructions", "Keep a log.")?;
    desktop.type_into("MEMORY.md memory", "Use test fixtures.")?;
    desktop.click("Create bot")?;
    desktop.settle();
    desktop.lay_out(Size::new(1200.0, 800.0));
    for tab in ["Files", "Chats"] {
        let id = desktop.find(Role::Tab, tab)?;
        desktop.ui.perform(id, &UiAction::Click)?;
        if tab == "Files" {
            desktop.find(Role::Text, "Keep a log.")?;
            desktop.find(Role::Text, "Use test fixtures.")?;
        }
    }
    desktop.type_into("Bot chat title", "Performance audit")?;
    desktop.click("New bot chat")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while daemon.counts()?.0 < 2 {
        ensure!(Instant::now() < deadline, "no linked chat");
        std::thread::sleep(Duration::from_millis(5));
        desktop.tick()?;
    }
    let id = desktop.find(Role::Tab, "Home")?;
    desktop.ui.perform(id, &UiAction::Click)?;
    desktop.click("Open home chat")?;
    desktop.find(Role::Button, "Home chat is open")?;
    let fresh = Controller::new(daemon.clone(), index, None)?;
    assert_eq!(fresh.bots()[0].chats.len(), 1);
    assert_eq!(daemon.counts()?, (2, 0));
    Ok(())
}
