//! Last-activity ages: the rules, and the sidebar of the real views.

use std::collections::BTreeMap;
use std::num::NonZeroU128;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow, ensure};
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::ui::ages::{Age, Ledger, Record, time_ago};
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

fn chat() -> ConversationId {
    ConversationId::new(NonZeroU128::MIN)
}

#[test]
fn ages_are_compact_whole_units() {
    for (seconds, label) in [
        (0, "now"),
        (59, "now"),
        (60, "1m"),
        (3599, "59m"),
        (3600, "1h"),
        (86_399, "23h"),
        (86_400, "1d"),
        (604_799, "6d"),
        (604_800, "1w"),
        (60 * 604_800, "60w"),
    ] {
        assert_eq!(time_ago(seconds).to_string(), label, "{seconds}");
    }
}

#[test]
fn only_watched_activity_has_an_age() {
    let id = chat();
    let mut ledger = Ledger::default();
    ledger.observe(id, 4, false, 100);
    assert!(ledger.ages(100).is_empty(), "loaded history has no age");
    ledger.observe(id, 5, true, 200);
    assert_eq!(ledger.ages(320).get(&id), Some(&Age::Minutes(2)));
    assert_eq!(ledger.observe(id, 5, true, 300), None);
    assert_eq!(ledger.ages(100).get(&id), Some(&Age::Now));
    // Caught up after not being followed: the time is unknown again.
    ledger.observe(id, 9, false, 400);
    assert!(ledger.ages(400).is_empty());
}

#[test]
fn a_saved_age_holds_only_while_the_history_is_unchanged() {
    let id = chat();
    let saved = BTreeMap::from([(
        id,
        Record {
            through: 3,
            seen: Some(100),
        },
    )]);
    let mut same = Ledger::new(saved.clone());
    same.observe(id, 3, false, 7300);
    assert_eq!(same.ages(7300).get(&id), Some(&Age::Hours(2)));

    let mut moved = Ledger::new(saved);
    moved.observe(id, 4, false, 7300);
    assert!(moved.ages(7300).is_empty());
}

#[test]
fn the_first_event_of_an_empty_chat_is_activity() {
    let id = chat();
    let mut ledger = Ledger::default();
    ledger.empty(id);
    ledger.observe(id, 1, false, 100);
    assert_eq!(ledger.ages(100).get(&id), Some(&Age::Now));
}

#[derive(Clone, Default)]
struct Daemon(Arc<Mutex<BTreeMap<ConversationId, Vec<EventEnvelope>>>>);

impl Daemon {
    fn append(&self, id: ConversationId, title: &str) -> anyhow::Result<Sequence> {
        let mut chats = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
        let events = chats.entry(id).or_default();
        let sequence = Sequence(events.len() as u64 + 1);
        events.push(EventEnvelope {
            version: PROTOCOL_VERSION,
            conversation: id,
            sequence,
            event: Event::ConversationCreated {
                title: title.into(),
            },
        });
        Ok(sequence)
    }
}

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        match request {
            Request::Submit(envelope) => {
                let Command::CreateConversation { title } = &envelope.command else {
                    anyhow::bail!("only creation is supported");
                };
                Ok(Response::Submitted(Submission::Accepted(Receipt {
                    command_id: envelope.id,
                    sequence: self.append(envelope.conversation, title)?,
                })))
            }
            Request::Subscribe {
                conversation,
                after,
                ..
            } => {
                let chats = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
                let new = chats.get(conversation).into_iter().flatten();
                Ok(Response::Replay(Replay::Events(
                    new.filter(|e| e.sequence > *after).cloned().collect(),
                )))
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

    fn shows(&mut self, text: &str) -> bool {
        self.nodes()
            .iter()
            .any(|(_, _, name)| name.trim_end() == text)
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

    fn perform(&mut self, role: Role, name: &str, action: &UiAction) -> anyhow::Result<()> {
        let id = self
            .nodes()
            .into_iter()
            .find(|(_, found, label)| *found == role && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no {name}"))?;
        self.ui.perform(id, action)?;
        Ok(())
    }
}

#[test]
fn a_chat_created_here_keeps_its_age_across_restarts() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let daemon = Daemon::default();
    let mut desktop = Desktop::connect(daemon.clone(), index.clone())?;
    let text = "Parser work".to_owned();
    desktop.perform(
        Role::TextField,
        "New chat title",
        &UiAction::TypeText { text },
    )?;
    desktop.perform(Role::Button, "New chat", &UiAction::Click)?;
    desktop.wait_for("now")?;
    // Dropping the window writes what is pending.
    drop(desktop);

    let mut desktop = Desktop::connect(daemon, index)?;
    desktop.wait_for("Parser work")?;
    desktop.wait_for("now")?;
    Ok(())
}

#[test]
fn saved_times_age_and_unobserved_history_shows_none() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let daemon = Daemon::default();
    let watched = chat();
    let unknown = ConversationId::new(NonZeroU128::MAX);
    daemon.append(watched, "Seen before")?;
    daemon.append(unknown, "Never seen")?;
    index.save(&[watched, unknown])?;
    let then = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() - 3 * 3600;
    let records = BTreeMap::from([(
        watched,
        Record {
            through: 1,
            seen: Some(then),
        },
    )]);
    std::fs::write(
        directory.path().join("list.ages"),
        serde_json::to_vec(&records)?,
    )?;

    let mut desktop = Desktop::connect(daemon, index)?;
    desktop.wait_for("Seen before")?;
    desktop.wait_for("Never seen")?;
    desktop.wait_for("3h")?;
    assert!(!desktop.shows("now"));
    Ok(())
}
