//! Sidebar rows keep their semantic identity as chats arrive and titles change.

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

/// Records created chats, and can keep one chat's history back.
#[derive(Clone, Default)]
struct Daemon {
    chats: Arc<Mutex<BTreeMap<ConversationId, Vec<EventEnvelope>>>>,
    /// The title of the chat whose history is kept back.
    held: Arc<Mutex<Option<&'static str>>>,
}

impl Daemon {
    fn hold(&self, title: Option<&'static str>) -> anyhow::Result<()> {
        *self.held.lock().map_err(|_| anyhow!("poisoned"))? = title;
        Ok(())
    }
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
                let held = *self.held.lock().map_err(|_| anyhow!("poisoned"))?;
                let events = chats.get(conversation).map_or(&[][..], Vec::as_slice);
                let kept_back = events.iter().any(|envelope| {
                    matches!(&envelope.event, Event::ConversationCreated { title }
                        if Some(title.as_str()) == held)
                });
                let new = events
                    .iter()
                    .filter(|e| !kept_back && e.sequence > *after)
                    .cloned();
                Ok(Response::Replay(Replay::Events(new.collect())))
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
    resized: u8,
}

impl Desktop {
    fn connect(daemon: Daemon, index: Index) -> anyhow::Result<Self> {
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Controller::new(daemon, index, None),
            rexcode_ui::ui::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        let mut desktop = Self {
            ui,
            timers,
            resized: 0,
        };
        desktop.tick()?;
        Ok(desktop)
    }

    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

    /// The list mounts only the rows that fit, so it needs a real height.
    fn lay_out(&mut self) {
        let mut layout = view::LayoutState::new(taffy_layout::TaffyEngine::new());
        let mut text = view::TextCache::new(graphics::RecordingTextSystem);
        self.ui.set_viewport(Size::new(1200.0, 2000.0));
        let start = Instant::now();
        // Measured sizes reach the views on the following update.
        for _ in 0..4 {
            self.ui.update(start.elapsed());
            self.ui.layout(&mut layout, &mut text);
            let _ = self.ui.take_frame();
            text.finish_frame();
        }
    }

    /// Every named node in reading order.
    fn nodes(&mut self) -> Vec<(SemanticId, Role, String)> {
        // Without frames, a resize is what marks the semantic tree stale.
        self.resized ^= 1;
        let size = 800.0 + f32::from(self.resized);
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
        self.lay_out();
        self.nodes()
            .iter()
            .any(|(_, _, name)| name.trim_end() == text)
    }

    fn find(&mut self, role: Role, name: &str) -> anyhow::Result<SemanticId> {
        self.lay_out();
        self.nodes()
            .into_iter()
            .find(|(_, found, label)| *found == role && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no {name}"))
    }

    /// Ticks until `text` is on screen.
    fn wait(&mut self, text: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.shows(text) {
            ensure!(Instant::now() < deadline, "never showed {text}");
            std::thread::sleep(Duration::from_millis(5));
            self.tick()?;
        }
        Ok(())
    }

    fn create(&mut self, title: &str) -> anyhow::Result<()> {
        let field = self.find(Role::TextField, "New chat title")?;
        self.ui
            .perform(field, &UiAction::TypeText { text: title.into() })?;
        let button = self.find(Role::Button, "New chat")?;
        self.ui.perform(button, &UiAction::Click)?;
        self.wait(&format!("Archive {title}"))
    }
}

#[test]
fn rows_keep_their_identity_through_a_rename_and_an_arrival() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let daemon = Daemon::default();
    let mut desktop = Desktop::connect(daemon.clone(), index.clone())?;
    desktop.create("Fix the build")?;
    desktop.create("Tidy the tests")?;
    drop(desktop);

    // One chat opens without its title, which reaches the row later.
    daemon.hold(Some("Tidy the tests"))?;
    let mut desktop = Desktop::connect(daemon.clone(), index)?;
    desktop.wait("Archive Fix the build")?;
    let fix = desktop.find(Role::Button, "Archive Fix the build")?;
    let unnamed: Vec<SemanticId> = desktop
        .nodes()
        .into_iter()
        .filter(|(id, role, name)| {
            *role == Role::Button && *id != fix && name.starts_with("Archive ")
        })
        .map(|(id, _, _)| id)
        .collect();
    let &[tidy] = unnamed.as_slice() else {
        anyhow::bail!("expected one other row, found {}", unnamed.len());
    };

    daemon.hold(None)?;
    desktop.wait("Archive Tidy the tests")?;
    assert_eq!(desktop.find(Role::Button, "Archive Tidy the tests")?, tidy);
    assert_eq!(desktop.find(Role::Button, "Archive Fix the build")?, fix);

    // The newest chat is listed first, moving both rows down.
    desktop.create("Brand new")?;
    assert_eq!(desktop.find(Role::Button, "Archive Fix the build")?, fix);
    assert_eq!(desktop.find(Role::Button, "Archive Tidy the tests")?, tidy);
    Ok(())
}
