//! Drives the composer's date picker without a window, through the semantic
//! tree.

use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, ensure};
use crownui::ext::Ui;
use crownui::kit::CalendarDate;
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

/// Accepts every command, and replays the chats that were created.
#[derive(Default)]
struct Daemon(Mutex<Vec<EventEnvelope>>);

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut events = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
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

struct Node {
    id: SemanticId,
    role: Role,
    name: String,
    value: Option<String>,
}

struct Desktop {
    ui: Ui,
    timers: mpsc::Receiver<TaskId>,
    frames: u8,
    _directory: tempfile::TempDir,
}

impl Desktop {
    /// A desktop showing a new, empty chat.
    fn new_chat() -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Controller::new(Daemon::default(), index, None),
            rexcode_ui::ui::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        let mut desktop = Self {
            ui,
            timers,
            frames: 0,
            _directory: directory,
        };
        desktop.tick()?;
        desktop.type_into("New chat title", "Dates")?;
        desktop.click("New chat")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !desktop.nodes().iter().any(|n| n.name == "No messages yet.") {
            ensure!(Instant::now() < deadline, "the chat never appeared");
            std::thread::sleep(Duration::from_millis(5));
            desktop.tick()?;
        }
        Ok(desktop)
    }

    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

    fn nodes(&mut self) -> Vec<Node> {
        // Without frames, a resize is what marks the semantic tree stale.
        self.frames ^= 1;
        let size = 800.0 + f32::from(self.frames);
        self.ui.set_viewport(Size::new(size, size));
        let mut layout = view::LayoutState::new(taffy_layout::TaffyEngine::new());
        let mut text = view::TextCache::new(graphics::RecordingTextSystem);
        for _ in 0..3 {
            self.ui.update(Duration::from_millis(16));
            self.ui.layout(&mut layout, &mut text);
            let _ = self.ui.take_frame();
            text.finish_frame();
        }
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        let mut found = Vec::new();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if let Some(name) = &node.name {
                    found.push(Node {
                        id,
                        role: node.role,
                        name: name.clone(),
                        value: node.value.clone(),
                    });
                }
                stack.extend(node.children.iter().rev().copied());
            }
        }
        found
    }

    fn find(&mut self, role: Role, name: &str) -> anyhow::Result<Node> {
        self.nodes()
            .into_iter()
            .find(|node| node.role == role && node.name == name)
            .with_context(|| format!("no {name}"))
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        let id = self.find(Role::Button, name)?.id;
        self.ui.perform(id, &UiAction::Click)?;
        Ok(())
    }

    fn type_into(&mut self, field: &str, text: &str) -> anyhow::Result<()> {
        let id = self.find(Role::TextField, field)?.id;
        self.ui
            .perform(id, &UiAction::TypeText { text: text.into() })?;
        Ok(())
    }

    /// Presses a key with the focus on the grid.
    fn press(&mut self, key: &str) -> anyhow::Result<()> {
        let grid = self.find(Role::Group, "Calendar days")?.id;
        let focus = self.ui.focused_semantic_id();
        let role = focus.and_then(|id| self.ui.semantic_tree().get(id).map(|n| n.role));
        ensure!(
            focus == Some(grid),
            "the grid does not have the keyboard, focus role {role:?}"
        );
        let keybind = key.parse().map_err(|error| anyhow!("{error:?}"))?;
        self.ui.perform(grid, &UiAction::PressKey { keybind })?;
        Ok(())
    }

    fn open(&mut self) -> bool {
        self.find(Role::Group, "Calendar days").is_ok()
    }

    /// The day the keyboard is on, which is written under the grid.
    fn cursor(&mut self) -> anyhow::Result<CalendarDate> {
        self.nodes()
            .iter()
            .filter(|node| node.role == Role::Text)
            .find_map(|node| parse(&node.name))
            .context("no date under the grid")
    }

    fn draft(&mut self) -> anyhow::Result<String> {
        Ok(self
            .find(Role::TextField, "Message")?
            .value
            .unwrap_or_default())
    }
}

fn parse(date: &str) -> Option<CalendarDate> {
    let mut parts = date.split('-');
    let date = CalendarDate::new(
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    parts.next().is_none().then_some(date)
}

fn iso(date: CalendarDate) -> String {
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

#[test]
fn the_keyboard_picks_a_day_into_the_draft() -> anyhow::Result<()> {
    let mut desktop = Desktop::new_chat()?;
    desktop.type_into("Message", "due")?;
    desktop.click("Insert date")?;
    let start = desktop.cursor()?;

    desktop.press("ArrowRight")?;
    desktop.press("ArrowDown")?;
    let moved = CalendarDate::from_days_since_epoch(start.days_since_epoch() + 8);
    assert_eq!(desktop.cursor()?, moved);
    desktop.press("Enter")?;

    assert!(!desktop.open());
    assert_eq!(desktop.draft()?, format!("due {} ", iso(moved)));
    let message = desktop.find(Role::TextField, "Message")?.id;
    assert_eq!(desktop.ui.focused_semantic_id(), Some(message));
    Ok(())
}

#[test]
fn months_are_paged_and_a_day_is_clicked() -> anyhow::Result<()> {
    let mut desktop = Desktop::new_chat()?;
    desktop.click("Insert date")?;
    let start = desktop.cursor()?;

    desktop.click("Next month")?;
    let next = start.first_of_month_shifted(1);
    assert_eq!(desktop.cursor()?.first_of_month_shifted(0), next);
    desktop.find(Role::Heading, &next.month_title())?;
    desktop.click("Previous month")?;
    desktop.click("Previous month")?;
    let previous = start.first_of_month_shifted(-1);
    assert_eq!(desktop.cursor()?.first_of_month_shifted(0), previous);

    let chosen = iso(CalendarDate::new(previous.year, previous.month, 15));
    desktop.click(&chosen)?;
    assert!(!desktop.open());
    assert_eq!(desktop.draft()?, format!("{chosen} "));
    Ok(())
}

#[test]
fn escape_and_cancel_leave_the_draft_alone() -> anyhow::Result<()> {
    let mut desktop = Desktop::new_chat()?;
    desktop.click("Insert date")?;
    desktop.press("Escape")?;
    assert!(!desktop.open());

    desktop.click("Insert date")?;
    desktop.click("Cancel date")?;
    assert!(!desktop.open());
    assert_eq!(desktop.draft()?, "");
    Ok(())
}
