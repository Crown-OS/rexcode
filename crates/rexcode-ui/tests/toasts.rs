//! Toasts for unwatched chats: the rules, and the views driven through the
//! semantic tree against a daemon double whose turns fail when interrupted.

use std::collections::{BTreeSet, HashMap};
use std::num::NonZeroU128;
use std::path::Path;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, ensure};
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::model::{Model, Screen};
use rexcode_ui::ui::toasts::chimes::{Chime, MAX_PENDING, Player};
use rexcode_ui::ui::toasts::{
    COMPLETED_TICKS, FAILED_TICKS, MAX_QUEUED, MAX_VISIBLE, Notifications, SETTLE_TICKS, Status,
};
use rexcode_ui::ui::{Appearance, Preferences, Store};
use rexcode_ui::worker::{Transport, Update};
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

fn number(value: u128) -> NonZeroU128 {
    NonZeroU128::MIN.saturating_add(value)
}

fn chat(value: u128) -> ConversationId {
    ConversationId::new(number(value))
}

fn apply(model: &mut Model, id: ConversationId, sequence: u64, event: Event) {
    model.apply(Update::Polled {
        conversation: id,
        result: Ok(Response::Replay(Replay::Events(vec![EventEnvelope {
            version: PROTOCOL_VERSION,
            conversation: id,
            sequence: Sequence(sequence),
            event,
        }]))),
    });
}

/// Loaded chats on the dashboard, where none is watched.
fn loaded(count: u128) -> Model {
    let mut model = Model::new((0..count).map(chat));
    for value in 0..count {
        let title = format!("Chat {value}");
        apply(
            &mut model,
            chat(value),
            1,
            Event::ConversationCreated { title },
        );
    }
    model
}

fn start(model: &mut Model, value: u128) {
    let event = Event::CommandAccepted {
        command_id: CommandId::new(number(value)),
        command: Command::SendMessage {
            message_id: MessageId::new(number(value)),
            text: "go".into(),
        },
    };
    apply(model, chat(value), 2, event);
}

fn finish(model: &mut Model, value: u128, outcome: Outcome) {
    let event = Event::OutcomeRecorded {
        command_id: CommandId::new(number(value)),
        outcome,
    };
    apply(model, chat(value), 3, event);
}

fn failed() -> Outcome {
    Outcome::Failed(Failure {
        code: "boom".into(),
        message: "it broke".into(),
    })
}

/// Runs one turn in each chat of `values`, observing before and after.
fn run(notices: &mut Notifications, model: &mut Model, values: &[u128], outcome: &Outcome) {
    let archived = BTreeSet::new();
    for &value in values {
        start(model, value);
    }
    notices.observe(model, &archived);
    for &value in values {
        finish(model, value, outcome.clone());
    }
    notices.observe(model, &archived);
}

#[test]
fn reports_only_turns_seen_running() {
    let mut model = loaded(3);
    // History that had already ended when first observed.
    start(&mut model, 0);
    finish(&mut model, 0, failed());
    let mut notices = Notifications::default();
    notices.observe(&model, &BTreeSet::new());
    assert_eq!(notices.visible().count(), 0);

    run(&mut notices, &mut model, &[1], &Outcome::Succeeded);
    run(&mut notices, &mut model, &[2], &failed());
    let shown: Vec<_> = notices
        .visible()
        .map(|toast| (toast.chat, toast.status, toast.detail.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            (chat(1), Status::Completed, "Finished"),
            (chat(2), Status::Failed, "Failed: it broke"),
        ]
    );
}

#[test]
fn silent_for_watched_archived_and_cancelled_turns() {
    let mut model = loaded(3);
    let mut notices = Notifications::default();
    run(&mut notices, &mut model, &[0], &Outcome::Cancelled);
    assert_eq!(notices.visible().count(), 0);

    model.open(chat(1));
    run(&mut notices, &mut model, &[1], &Outcome::Succeeded);
    assert_eq!(notices.visible().count(), 0);

    start(&mut model, 2);
    let archived = BTreeSet::from([chat(2)]);
    notices.observe(&model, &archived);
    finish(&mut model, 2, failed());
    notices.observe(&model, &archived);
    assert_eq!(notices.visible().count(), 0);
}

#[test]
fn opening_the_chat_removes_its_toast() {
    let mut model = loaded(1);
    let mut notices = Notifications::default();
    run(&mut notices, &mut model, &[0], &Outcome::Succeeded);
    assert_eq!(notices.visible().count(), 1);
    model.open(chat(0));
    assert_eq!(model.screen, Screen::Chats);
    notices.observe(&model, &BTreeSet::new());
    assert_eq!(notices.visible().count(), 0);
}

#[test]
fn bounded_and_only_shown_toasts_expire() {
    let count = MAX_QUEUED as u128 + 2;
    let mut model = loaded(count);
    let mut notices = Notifications::default();
    let values: Vec<u128> = (0..count).collect();
    run(&mut notices, &mut model, &values, &Outcome::Succeeded);
    assert_eq!(notices.visible().count(), MAX_VISIBLE);

    let mut batches = 0;
    while notices.visible().count() > 0 {
        for _ in 1..COMPLETED_TICKS {
            assert!(!notices.tick());
        }
        assert!(notices.tick());
        batches += 1;
    }
    assert_eq!(batches, MAX_QUEUED / MAX_VISIBLE);
}

#[test]
fn failures_stay_longer() {
    let mut model = loaded(1);
    let mut notices = Notifications::default();
    run(&mut notices, &mut model, &[0], &failed());
    for _ in 1..FAILED_TICKS {
        notices.tick();
    }
    assert_eq!(notices.visible().count(), 1);
    assert!(notices.tick());
}

#[test]
fn turned_off_drops_and_never_replays() {
    let mut model = loaded(2);
    let mut notices = Notifications::default();
    run(&mut notices, &mut model, &[0], &Outcome::Succeeded);
    notices.set_enabled(false);
    assert_eq!(notices.visible().count(), 0);
    run(&mut notices, &mut model, &[1], &Outcome::Succeeded);
    notices.set_enabled(true);
    notices.observe(&model, &BTreeSet::new());
    assert_eq!(notices.visible().count(), 0);
}

/// The chimes fixture: one chat's turns, each with its own command and
/// sequence numbers, and the notifications watching them.
struct Chimes {
    model: Model,
    notices: Notifications,
    sequence: u64,
    command: u128,
}

impl Chimes {
    fn new() -> Self {
        let mut fixture = Self {
            model: loaded(1),
            notices: Notifications::default(),
            sequence: 1,
            command: 0,
        };
        fixture.observe();
        fixture
    }

    fn observe(&mut self) {
        self.notices.observe(&self.model, &BTreeSet::new());
    }

    fn event(&mut self, event: Event) {
        self.sequence += 1;
        apply(&mut self.model, chat(0), self.sequence, event);
        self.observe();
    }

    fn start(&mut self) {
        self.command += 1;
        let command = Command::SendMessage {
            message_id: MessageId::new(number(self.command)),
            text: "go".into(),
        };
        self.event(Event::CommandAccepted {
            command_id: CommandId::new(number(self.command)),
            command,
        });
    }

    fn end(&mut self, outcome: Outcome) {
        self.event(Event::OutcomeRecorded {
            command_id: CommandId::new(number(self.command)),
            outcome,
        });
    }

    /// Everything that rings from now until well past the settling time.
    fn settle(&mut self) -> Vec<Chime> {
        let mut played: Vec<_> = self.notices.take_chime().into_iter().collect();
        for _ in 0..SETTLE_TICKS * 2 {
            self.notices.tick();
            played.extend(self.notices.take_chime());
        }
        played
    }
}

#[test]
fn chimes_done_waits_for_the_chat_to_settle() {
    let mut fixture = Chimes::new();
    fixture.start();
    assert_eq!(fixture.settle(), []);
    fixture.end(Outcome::Succeeded);
    for _ in 1..SETTLE_TICKS {
        fixture.notices.tick();
        assert_eq!(fixture.notices.take_chime(), None);
    }
    fixture.notices.tick();
    assert_eq!(fixture.notices.take_chime(), Some(Chime::Done));
    fixture.observe();
    assert_eq!(fixture.settle(), []);
}

#[test]
fn chimes_your_own_send_never_rings_done() -> anyhow::Result<()> {
    let mut fixture = Chimes::new();
    fixture.start();
    fixture.end(Outcome::Succeeded);
    fixture.start();
    assert_eq!(fixture.settle(), []);

    fixture.end(Outcome::Succeeded);
    fixture.model.set_draft_for(chat(0), "more");
    fixture
        .model
        .send_to(chat(0), CommandId::new(number(100)))?;
    fixture.observe();
    assert_eq!(fixture.settle(), []);
    Ok(())
}

#[test]
fn chimes_failures_ring_at_once_and_only_once() {
    let mut fixture = Chimes::new();
    fixture.start();
    fixture.end(failed());
    assert_eq!(fixture.notices.take_chime(), Some(Chime::Attention));
    fixture.observe();
    assert_eq!(fixture.settle(), []);
}

#[test]
fn chimes_skip_history_and_cancelled_turns() {
    let mut model = loaded(1);
    start(&mut model, 0);
    finish(&mut model, 0, failed());
    let mut notices = Notifications::default();
    notices.observe(&model, &BTreeSet::new());
    assert_eq!(notices.take_chime(), None);

    let mut fixture = Chimes::new();
    fixture.start();
    fixture.end(Outcome::Cancelled);
    assert_eq!(fixture.settle(), []);
}

#[test]
fn chimes_completion_off_leaves_failures_ringing() {
    let mut fixture = Chimes::new();
    fixture.notices.set_completion_sound(false);
    fixture.start();
    fixture.end(Outcome::Succeeded);
    assert_eq!(fixture.settle(), []);
    fixture.start();
    fixture.end(failed());
    assert_eq!(fixture.settle(), [Chime::Attention]);
}

#[test]
fn chimes_disabled_never_ring_or_replay() {
    for disable in [Notifications::set_enabled, Notifications::set_sound] {
        let mut fixture = Chimes::new();
        // Turned off while settling, then on again.
        fixture.start();
        fixture.end(Outcome::Succeeded);
        disable(&mut fixture.notices, false);
        disable(&mut fixture.notices, true);
        assert_eq!(fixture.settle(), []);
        // Ended while off.
        disable(&mut fixture.notices, false);
        fixture.start();
        fixture.end(failed());
        disable(&mut fixture.notices, true);
        fixture.observe();
        assert_eq!(fixture.settle(), []);
    }
}

#[test]
fn chimes_opening_the_chat_cancels_done() {
    let mut fixture = Chimes::new();
    fixture.start();
    fixture.end(Outcome::Succeeded);
    fixture.model.open(chat(0));
    fixture.observe();
    assert_eq!(fixture.settle(), []);
}

#[test]
fn chimes_player_never_blocks_and_silence_drops_waiting() -> anyhow::Result<()> {
    let limit = Duration::from_secs(5);
    let (started, starts) = mpsc::channel();
    let (release, gate) = mpsc::channel::<()>();
    let mut player = Player::new(move |chime| {
        let _ = started.send(chime);
        let _ = gate.recv();
    });
    assert!(player.play(Chime::Done));
    assert_eq!(starts.recv_timeout(limit)?, Chime::Done);
    // The worker is held, so only the queue's capacity is accepted.
    for _ in 0..MAX_PENDING {
        assert!(player.play(Chime::Done));
    }
    assert!(!player.play(Chime::Done));

    player.silence();
    drop(player);
    drop(release);
    // The worker ends without playing what was waiting.
    assert_eq!(
        starts.recv_timeout(limit),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    Ok(())
}

/// A message starts a turn that runs until an interrupt, which fails it.
#[derive(Default)]
struct Daemon(Mutex<HashMap<ConversationId, Vec<EventEnvelope>>>);

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut histories = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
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
                        outcome: failed(),
                    }],
                    _ => Vec::new(),
                };
                let events = histories.entry(envelope.conversation).or_default();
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

    fn fail_unwatched(&mut self, title: &str) -> anyhow::Result<()> {
        self.click("Chats")?;
        self.type_into("New chat title", title)?;
        self.click("New chat")?;
        self.wait_for("No messages yet.")?;
        self.type_into("Message", "go")?;
        self.click("Send")?;
        self.wait_for("Assistant is working…")?;
        self.click("Dashboard")?;
        let interrupt = format!("Interrupt {title}");
        // The tray stays open once opened; a second click would fold it.
        if self.find(Role::Button, &interrupt).is_err() {
            self.click("Running (1)")?;
        }
        self.click(&interrupt)
    }
}

/// A window on `store`, as at launch, before any timer has run.
fn launch(list: &Path, store: Store) -> Desktop {
    let index = Index::new(list);
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || Controller::new(Daemon::default(), index, None),
        store,
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));
    Desktop {
        ui,
        timers,
        frames: 0,
    }
}

const SWITCHES: [&str; 3] = ["Notifications", "Sounds", "Completion sound"];

#[test]
fn switches_persist_across_launches() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let list = directory.path().join("list.json");
    let file = directory.path().join("preferences.json");

    let mut first = launch(&list, Store::at(&file));
    for name in SWITCHES {
        first.find(Role::Button, &format!("{name}: on"))?;
    }
    assert!(!file.exists(), "launching saves nothing");
    for name in SWITCHES {
        first.click(&format!("{name}: on"))?;
    }
    // The appearance controls hold older preferences, which must not win.
    first.click("Appearance")?;
    first.click("Dark")?;
    drop(first);
    let saved = Store::at(&file).load()?;
    assert_eq!(saved.appearance, Appearance::Dark);
    assert!(saved.notifications_off && saved.sounds_off && saved.completion_sound_off);

    let mut second = launch(&list, Store::at(&file));
    for name in SWITCHES {
        second.find(Role::Button, &format!("{name}: off"))?;
    }
    second.tick()?;
    second.fail_unwatched("Quiet")?;
    second.wait_for("Nothing is running")?;
    assert!(!second.shows("Quiet: Failed"));
    // One switch turned back on leaves the others and the appearance alone.
    second.click("Sounds: off")?;
    drop(second);
    assert_eq!(
        Store::at(&file).load()?,
        Preferences {
            appearance: Appearance::Dark,
            notifications_off: true,
            completion_sound_off: true,
            ..Preferences::default()
        }
    );

    let mut third = launch(&list, Store::at(&file));
    third.find(Role::Button, "Notifications: off")?;
    third.find(Role::Button, "Sounds: on")?;
    third.find(Role::Button, "Completion sound: off")?;
    Ok(())
}

#[test]
fn older_preferences_leave_the_switches_on_and_searchable() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let file = directory.path().join("preferences.json");
    let older = r#"{"appearance":"dark"}"#;
    std::fs::write(&file, older)?;

    let mut desktop = launch(&directory.path().join("list.json"), Store::at(&file));
    for name in SWITCHES {
        desktop.find(Role::Button, &format!("{name}: on"))?;
    }
    assert_eq!(std::fs::read_to_string(&file)?, older);

    desktop.click("Appearance")?;
    desktop.type_into("Search settings", "task completed")?;
    desktop.find(Role::Button, "Go to Completion sound")?;
    Ok(())
}

#[test]
fn a_damaged_file_is_reported_and_kept() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let file = directory.path().join("preferences.json");
    std::fs::write(&file, "not json")?;

    let mut desktop = launch(&directory.path().join("list.json"), Store::at(&file));
    desktop.click("Sounds: on")?;
    desktop.find(Role::Button, "Sounds: off")?;
    assert!(desktop.shows("Not saved:"));
    assert_eq!(std::fs::read_to_string(&file)?, "not json");
    Ok(())
}

#[test]
fn toast_actions_view_dismiss_and_switch_off() -> anyhow::Result<()> {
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
    desktop.tick()?;
    // Tests make no noise.
    desktop.click("Sounds: on")?;
    desktop.find(Role::Button, "Sounds: off")?;

    desktop.fail_unwatched("Alpha")?;
    desktop.wait_for("Alpha: Failed: it broke")?;
    desktop.click("Dismiss notification for Alpha")?;
    assert!(!desktop.shows("Alpha: Failed"));

    desktop.fail_unwatched("Beta")?;
    desktop.wait_for("Beta: Failed: it broke")?;
    desktop.click("View Beta")?;
    assert!(!desktop.shows("Beta: Failed"));
    assert!(!desktop.shows("No run loaded"), "Beta is open");

    desktop.click("Notifications: on")?;
    desktop.find(Role::Button, "Notifications: off")?;
    desktop.fail_unwatched("Gamma")?;
    desktop.wait_for("Nothing is running")?;
    assert!(!desktop.shows("Gamma: Failed"));
    Ok(())
}
