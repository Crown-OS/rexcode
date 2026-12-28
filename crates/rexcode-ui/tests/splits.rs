//! Side by side chat panes: the model's rules for two to six of them, and two
//! chats streaming at once, driven through the semantic tree of the real views.

use std::collections::HashMap;
use std::num::NonZeroU128;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, ensure};
use crownui::ext::{Keybind, PointerButton, PointerEvent, Ui, WindowEvent};
use crownui::prelude::{Point, Size};
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::model::{MAX_PANES, Model};
use rexcode_ui::present::transcript_changes;
use rexcode_ui::worker::{Job, Transport, Update};
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

fn chat(number: u128) -> ConversationId {
    ConversationId::new(NonZeroU128::MIN.saturating_add(number))
}

fn command(number: u128) -> CommandId {
    CommandId::new(NonZeroU128::MIN.saturating_add(number))
}

fn envelope(conversation: ConversationId, sequence: u64, event: Event) -> EventEnvelope {
    EventEnvelope {
        version: PROTOCOL_VERSION,
        conversation,
        sequence: Sequence(sequence),
        event,
    }
}

fn polled(conversation: ConversationId, events: Vec<EventEnvelope>) -> Update {
    Update::Polled {
        conversation,
        result: Ok(Response::Replay(Replay::Events(events))),
    }
}

/// A model with `count` loaded chats, the first of them selected.
fn loaded(count: u128) -> Model {
    let mut model = Model::new((0..count).map(chat));
    model.polls();
    for number in 0..count {
        let created = Event::ConversationCreated {
            title: format!("Chat {number}"),
        };
        model.apply(polled(
            chat(number),
            vec![envelope(chat(number), 1, created)],
        ));
    }
    model.open(chat(0));
    model
}

fn polled_chats(model: &mut Model) -> Vec<ConversationId> {
    model
        .polls()
        .into_iter()
        .filter_map(|job| match job {
            Job::Poll { conversation, .. } => Some(conversation),
            Job::Submit { .. } => None,
        })
        .collect()
}

#[test]
fn holds_two_to_six_distinct_chats() {
    let mut model = loaded(8);
    assert!(!model.open_beside(chat(0)), "already the selected chat");
    assert!(!model.open_beside(chat(99)), "unknown");
    for number in 1..MAX_PANES as u128 {
        assert!(model.open_beside(chat(number)));
        assert!(!model.open_beside(chat(number)), "no duplicates");
        assert_eq!(model.beside().len(), number as usize);
    }
    assert!(!model.open_beside(chat(6)), "six panes at most");
    assert_eq!(model.selected(), Some(chat(0)));
    assert_eq!(
        polled_chats(&mut model),
        (0..6).map(chat).collect::<Vec<_>>()
    );

    model.close_beside(chat(3));
    assert_eq!(model.beside(), [1, 2, 4, 5].map(chat));
}

#[test]
fn opening_a_side_chat_trades_places_with_the_selected_one() {
    let mut model = loaded(4);
    model.open_beside(chat(1));
    model.open_beside(chat(2));
    model.open(chat(2));
    assert_eq!(model.selected(), Some(chat(2)));
    assert_eq!(model.beside(), [chat(1), chat(0)]);

    // A chat from elsewhere replaces the selected one only.
    model.open(chat(3));
    assert_eq!(model.beside(), [chat(1), chat(0)]);

    model.deselect();
    model.open(chat(1));
    assert_eq!(model.beside(), [chat(0)]);
}

#[test]
fn six_chats_keep_their_own_drafts_and_turns() -> anyhow::Result<()> {
    let mut model = loaded(6);
    for number in 1..6 {
        model.open_beside(chat(number));
    }
    for number in 0..6 {
        model.set_draft_for(chat(number), format!("draft {number}"));
    }
    for number in (0..6).rev() {
        let job = model.send_to(chat(number), command(number))?;
        assert!(matches!(job, Job::Submit { conversation, .. } if conversation == chat(number)));
        let accepted = Event::CommandAccepted {
            command_id: command(number),
            command: Command::SendMessage {
                message_id: command(number).to_string().parse()?,
                text: format!("draft {number}"),
            },
        };
        model.apply(Update::Submitted {
            conversation: chat(number),
            result: Ok(Response::Submitted(Submission::Accepted(Receipt {
                command_id: command(number),
                sequence: Sequence(2),
            }))),
        });
        model.apply(polled(
            chat(number),
            vec![envelope(chat(number), 2, accepted)],
        ));
        assert_eq!(model.selected(), Some(chat(0)));
    }
    model.interrupt_chat(chat(4), command(10))?;
    for number in 0..6 {
        let conversation = model.conversation(chat(number)).context("chat")?;
        assert_eq!(conversation.draft(), "");
        assert_eq!(conversation.running_turn(), Some(command(number)));
        assert_eq!(conversation.is_sending(), number == 4);
    }
    Ok(())
}

#[test]
fn transcript_changes_copy_only_what_differs() -> anyhow::Result<()> {
    let mut model = loaded(1);
    let id = chat(0);
    let append = |model: &mut Model, sequence, number, text: &str| -> anyhow::Result<()> {
        let event = Event::MessageAppended {
            message_id: command(number).to_string().parse()?,
            text: text.into(),
        };
        model.apply(polled(id, vec![envelope(id, sequence, event)]));
        Ok(())
    };
    append(&mut model, 2, 1, "one")?;
    let conversation = model.conversation(id).context("chat")?;
    let (keep, shown) = transcript_changes(&[], conversation).context("new rows")?;
    assert_eq!((keep, shown.len()), (0, 1));
    assert!(transcript_changes(&shown, conversation).is_none());

    append(&mut model, 3, 2, "two")?;
    let conversation = model.conversation(id).context("chat")?;
    let (keep, added) = transcript_changes(&shown, conversation).context("appended")?;
    assert_eq!((keep, added.len()), (1, 1));
    assert_eq!(added[0].text, "two");
    Ok(())
}

type Histories = Arc<Mutex<HashMap<ConversationId, Vec<EventEnvelope>>>>;

/// A message starts a turn, which runs until it is interrupted. Replies arrive
/// when the test says so.
#[derive(Clone, Default)]
struct Daemon(Histories);

fn append(events: &mut Vec<EventEnvelope>, conversation: ConversationId, event: Event) {
    let sequence = events.len() as u64 + 1;
    events.push(envelope(conversation, sequence, event));
}

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut histories = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
        match request {
            Request::Submit(submitted) => {
                let id = submitted.conversation;
                let events = histories.entry(id).or_default();
                match &submitted.command {
                    Command::CreateConversation { title } => {
                        let title = title.clone();
                        append(events, id, Event::ConversationCreated { title });
                    }
                    Command::SendMessage { message_id, text } => {
                        let accepted = Event::CommandAccepted {
                            command_id: submitted.id,
                            command: submitted.command.clone(),
                        };
                        append(events, id, accepted);
                        let appended = Event::MessageAppended {
                            message_id: *message_id,
                            text: text.clone(),
                        };
                        append(events, id, appended);
                    }
                    Command::Interrupt { target } => {
                        let outcome = Event::OutcomeRecorded {
                            command_id: *target,
                            outcome: Outcome::Cancelled,
                        };
                        append(events, id, outcome);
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
    fn find(&self, title: &str) -> anyhow::Result<(ConversationId, Vec<EventEnvelope>)> {
        let histories = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
        histories
            .iter()
            .find(|(_, events)| {
                events.iter().any(
                    |e| matches!(&e.event, Event::ConversationCreated { title: t } if t == title),
                )
            })
            .map(|(id, events)| (*id, events.clone()))
            .with_context(|| format!("no chat {title}"))
    }

    /// The messages the user sent to a chat.
    fn sent(&self, title: &str) -> anyhow::Result<Vec<String>> {
        let (_, events) = self.find(title)?;
        Ok(events
            .into_iter()
            .filter_map(|e| match e.event {
                Event::MessageAppended { text, .. } => Some(text),
                _ => None,
            })
            .collect())
    }

    fn interrupted(&self, title: &str) -> anyhow::Result<bool> {
        let (_, events) = self.find(title)?;
        Ok(events
            .iter()
            .any(|e| matches!(e.event, Event::OutcomeRecorded { .. })))
    }

    /// Streams more of the reply to the chat's turn.
    fn reply(&self, title: &str, text: &str) -> anyhow::Result<()> {
        let (id, events) = self.find(title)?;
        let turn = events
            .iter()
            .find_map(|e| match e.event {
                Event::CommandAccepted { command_id, .. } => Some(command_id),
                _ => None,
            })
            .context("no turn")?;
        let delta = Event::AssistantDelta {
            message_id: MessageId::new(NonZeroU128::MAX),
            command_id: turn,
            text: text.into(),
        };
        let mut histories = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
        append(histories.get_mut(&id).context("no chat")?, id, delta);
        Ok(())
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

    fn shows(&mut self, text: &str) -> bool {
        self.nodes()
            .iter()
            .any(|(_, _, name)| name.trim_end() == text)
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

    fn wait_for(&mut self, text: &str) -> anyhow::Result<()> {
        self.wait_until(&format!("showed {text}"), |desktop| desktop.shows(text))
    }

    fn create(&mut self, title: &str) -> anyhow::Result<()> {
        self.type_into("New chat title", title)?;
        self.click("New chat")?;
        self.wait_until("created the chat", |desktop| {
            desktop.shows("No messages yet.") && desktop.shows(title)
        })
    }
}

#[test]
fn two_panes_stream_send_and_interrupt_independently() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let daemon = Daemon::default();
    let transport = daemon.clone();
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || Controller::new(transport, index, None),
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
    desktop.click("Chats")?;
    desktop.create("Alpha")?;
    desktop.create("Beta")?;

    desktop.click("Open Alpha alongside")?;
    desktop.find(Role::TextField, "Message")?;
    desktop.type_into("Message", "beta question")?;
    desktop.type_into("Message Alpha", "alpha question")?;

    desktop.click("Send to Alpha")?;
    desktop.wait_for("alpha question")?;
    assert_eq!(daemon.sent("Alpha")?, ["alpha question"]);
    assert!(daemon.sent("Beta")?.is_empty(), "its draft was not sent");
    desktop.click("Send")?;
    desktop.wait_for("beta question")?;
    assert_eq!(daemon.sent("Beta")?, ["beta question"]);

    daemon.reply("Alpha", "alpha says")?;
    daemon.reply("Beta", "beta says")?;
    desktop.wait_for("alpha says")?;
    desktop.wait_for("beta says")?;
    // Later deltas only grow the last row of each pane.
    daemon.reply("Alpha", " more")?;
    daemon.reply("Beta", " less")?;
    desktop.wait_for("alpha says more")?;
    desktop.wait_for("beta says less")?;

    desktop.click("Interrupt pane Alpha")?;
    desktop.wait_for("Interrupted")?;
    assert!(daemon.interrupted("Alpha")?);
    assert!(!daemon.interrupted("Beta")?);

    // A draft outlives its pane.
    desktop.type_into("Message Alpha", "later")?;
    desktop.click("Close pane Alpha")?;
    assert!(desktop.find(Role::TextField, "Message Alpha").is_err());
    desktop.wait_for("beta says less")?;
    desktop.click("Open Alpha alongside")?;

    // The panes trade places, keeping one of each.
    desktop.click("Make Alpha main")?;
    desktop.find(Role::TextField, "Message Beta")?;
    assert!(desktop.find(Role::TextField, "Message Alpha").is_err());
    desktop.click("Send")?;
    desktop.wait_for("later")?;
    assert_eq!(daemon.sent("Alpha")?, ["alpha question", "later"]);
    assert_eq!(daemon.sent("Beta")?, ["beta question"]);
    Ok(())
}

#[test]
fn a_side_pane_attaches_removes_and_sends_its_own_files() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = directory.path().join("project");
    std::fs::create_dir_all(project.join("src"))?;
    std::fs::write(project.join("notes.txt"), "words")?;
    std::fs::write(project.join("src/a b.rs"), "")?;
    let index = Index::new(directory.path().join("list.json"));
    let daemon = Daemon::default();
    let transport = daemon.clone();
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || {
            let controller = Controller::new(transport, index, None)?;
            Ok(controller.with_project(project))
        },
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
    desktop.click("Chats")?;
    desktop.create("Alpha")?;
    desktop.create("Beta")?;
    desktop.click("Open Alpha alongside")?;

    let attach = |desktop: &mut Desktop, choice: &str| -> anyhow::Result<()> {
        desktop.wait_until(&format!("offered {choice}"), |desktop| {
            desktop.find(Role::Button, choice).is_ok()
        })?;
        desktop.click(choice)
    };
    let remove = "Remove attached file notes.txt in Alpha";

    desktop.click("Attach file to Alpha")?;
    attach(&mut desktop, "Attach notes.txt to Alpha")?;
    desktop.find(Role::Button, remove)?;
    assert!(
        desktop
            .find(Role::Button, "Remove attached file notes.txt")
            .is_err(),
        "the main composer has no chip"
    );
    desktop.click(remove)?;
    assert!(desktop.find(Role::Button, remove).is_err());

    desktop.type_into("Message Alpha", "look")?;
    desktop.click("Attach file to Alpha")?;
    attach(&mut desktop, "Open folder src for Alpha")?;
    attach(&mut desktop, "Attach src/a b.rs to Alpha")?;
    desktop.find(Role::Button, "Remove attached file src/a b.rs in Alpha")?;

    desktop.click("Send to Alpha")?;
    desktop.wait_until("sent to Alpha", |_| {
        daemon.sent("Alpha").is_ok_and(|sent| !sent.is_empty())
    })?;
    let sent = daemon.sent("Alpha")?;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].trim_end(), "look [@a b.rs](src/a%20b.rs)");
    assert!(daemon.sent("Beta")?.is_empty());
    Ok(())
}

/// A window that is laid out, so that transcripts can be scrolled.
struct LaidOut {
    ui: Ui,
    timers: mpsc::Receiver<TaskId>,
    layout: view::LayoutState<taffy_layout::TaffyEngine>,
    text: view::TextCache<graphics::RecordingTextSystem>,
    start: Instant,
}

impl LaidOut {
    fn settle(&mut self) {
        for _ in 0..20 {
            if let Ok(id) = self.timers.try_recv() {
                self.ui.complete_task(id, Box::new(()));
            }
            self.ui.update(self.start.elapsed());
            self.ui.layout(&mut self.layout, &mut self.text);
            let _ = self.ui.take_frame();
            self.text.finish_frame();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn find(&mut self, role: Option<Role>, name: &str) -> Option<SemanticId> {
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if role.is_none_or(|role| node.role == role)
                    && node.name.as_ref().is_some_and(|n| n.trim_end() == name)
                {
                    return Some(id);
                }
                stack.extend(node.children.iter().copied());
            }
        }
        None
    }

    fn perform(&mut self, role: Option<Role>, name: &str, action: &UiAction) -> anyhow::Result<()> {
        let id = self
            .find(role, name)
            .with_context(|| format!("no {name}"))?;
        self.ui.perform(id, action)?;
        self.settle();
        Ok(())
    }

    fn offers(&mut self, button: &str) -> bool {
        self.find(Some(Role::Button), button).is_some()
    }

    fn focused_on(&mut self, field: &str) -> bool {
        let id = self.find(Some(Role::TextField), field);
        id.is_some() && self.ui.focused_semantic_id() == id
    }
}

#[test]
fn each_pane_jumps_to_its_latest_and_takes_the_keyboard() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    index.save(&[chat(0), chat(1)])?;
    let daemon = Daemon::default();
    {
        let mut histories = daemon.0.lock().map_err(|_| anyhow!("poisoned"))?;
        for i in 0..2 {
            let id = chat(i);
            let events = histories.entry(id).or_default();
            let title = format!("Pane {i}");
            append(events, id, Event::ConversationCreated { title });
            for n in 0..60 {
                let appended = Event::MessageAppended {
                    message_id: MessageId::new(NonZeroU128::MIN.saturating_add(n)),
                    text: format!("old {i} / {n}"),
                };
                append(events, id, appended);
            }
        }
    }
    let transport = daemon.clone();
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || {
            let mut controller = Controller::new(transport, index, None)?;
            // The last chat is selected.
            controller.open_beside(chat(0));
            Ok(controller)
        },
        rexcode_ui::ui::Store::in_memory(),
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));
    ui.set_viewport(Size::new(1600.0, 900.0));
    let mut window = LaidOut {
        ui,
        timers,
        layout: view::LayoutState::new(taffy_layout::TaffyEngine::new()),
        text: view::TextCache::new(graphics::RecordingTextSystem),
        start: Instant::now(),
    };
    window.settle();

    let main = "Jump to latest";
    let side = "Jump to latest in Pane 0";
    assert!(!window.offers(main) && !window.offers(side));
    let up = UiAction::Scroll {
        delta: crownui::prelude::Vector::new(0.0, -1500.0),
    };
    window.perform(None, "old 0 / 59", &up)?;
    assert!(window.offers(side) && !window.offers(main));
    window.perform(None, "old 1 / 59", &up)?;
    assert!(window.offers(side) && window.offers(main));

    window.perform(Some(Role::Button), side, &UiAction::Click)?;
    assert!(!window.offers(side) && window.offers(main));
    assert!(window.focused_on("Message Pane 0"));

    window.perform(Some(Role::Button), main, &UiAction::Click)?;
    assert!(!window.offers(main) && !window.offers(side));
    assert!(window.focused_on("Message"));
    Ok(())
}

impl LaidOut {
    /// The announced length of the track before a divider.
    fn divider(&mut self, name: &str) -> anyhow::Result<f32> {
        let id = self
            .find(Some(Role::Separator), name)
            .with_context(|| format!("no {name}"))?;
        let node = self.ui.semantic_tree().get(id).context("no node")?;
        Ok(node.value.as_deref().context("no value")?.parse()?)
    }

    /// Drags with the pointer from a quarter of the way along the divider,
    /// clear of where it crosses the dividers of the other direction.
    fn drag(&mut self, name: &str, dx: f32, dy: f32) -> anyhow::Result<f32> {
        let id = self
            .find(Some(Role::Separator), name)
            .with_context(|| format!("no {name}"))?;
        let bounds = self.ui.semantic_tree().get(id).context("no node")?.bounds;
        let from = Point::new(
            bounds.min_x() + bounds.size.width / 4.0,
            bounds.min_y() + bounds.size.height / 4.0,
        );
        let to = Point::new(from.x + dx, from.y + dy);
        let primary = |at| PointerEvent {
            button: Some(PointerButton::Primary),
            ..PointerEvent::mouse(at)
        };
        self.ui
            .handle_event(&WindowEvent::PointerDown(primary(from)));
        self.ui
            .handle_event(&WindowEvent::PointerMove(PointerEvent::mouse(to)));
        self.ui.handle_event(&WindowEvent::PointerUp(primary(to)));
        self.settle();
        self.divider(name)
    }

    fn press(&mut self, name: &str, key: &str) -> anyhow::Result<f32> {
        self.perform(Some(Role::Separator), name, &UiAction::Focus)?;
        let keybind: Keybind = key.parse().map_err(|_| anyhow!("bad key {key}"))?;
        self.perform(Some(Role::Separator), name, &UiAction::PressKey { keybind })?;
        self.divider(name)
    }
}

#[test]
fn dividers_resize_panes_down_to_a_floor_and_reset() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    index.save(&(0..4).map(chat).collect::<Vec<_>>())?;
    let daemon = Daemon::default();
    {
        let mut histories = daemon.0.lock().map_err(|_| anyhow!("poisoned"))?;
        for i in 0..4 {
            let title = format!("Pane {i}");
            let events = histories.entry(chat(i)).or_default();
            append(events, chat(i), Event::ConversationCreated { title });
        }
    }
    let transport = daemon.clone();
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || {
            let mut controller = Controller::new(transport, index, None)?;
            for i in 0..3 {
                controller.open_beside(chat(i));
            }
            Ok(controller)
        },
        rexcode_ui::ui::Store::in_memory(),
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));
    ui.set_viewport(Size::new(1600.0, 1200.0));
    let mut window = LaidOut {
        ui,
        timers,
        layout: view::LayoutState::new(taffy_layout::TaffyEngine::new()),
        text: view::TextCache::new(graphics::RecordingTextSystem),
        start: Instant::now(),
    };
    window.settle();

    let columns = "Resize columns 1 and 2";
    let even = window.divider(columns)?;
    let dragged = window.drag(columns, 100.0, 0.0)?;
    assert!((dragged - even - 100.0).abs() <= 1.0, "{even} {dragged}");
    assert!((window.drag(columns, -2000.0, 0.0)? - 288.0).abs() <= 1.0);
    assert!((window.press(columns, "ArrowRight")? - 304.0).abs() <= 1.0);
    assert!((window.press(columns, "ArrowLeft")? - 288.0).abs() <= 1.0);
    assert!((window.press(columns, "ArrowLeft")? - 288.0).abs() <= 1.0);
    assert_eq!(window.press(columns, "Home")?, even);

    let rows = "Resize rows 1 and 2";
    let even = window.divider(rows)?;
    let dragged = window.drag(rows, 0.0, 50.0)?;
    assert!((dragged - even - 50.0).abs() <= 1.0, "{even} {dragged}");
    window.perform(Some(Role::Separator), rows, &UiAction::DoubleClick)?;
    assert_eq!(window.divider(rows)?, even);
    Ok(())
}

/// Where a semantic node was laid out: left, top, right and bottom.
type Bounds = [f32; 4];

impl LaidOut {
    fn frame(&mut self) {
        if let Ok(id) = self.timers.try_recv() {
            self.ui.complete_task(id, Box::new(()));
        }
        self.ui.update(self.start.elapsed());
        self.ui.layout(&mut self.layout, &mut self.text);
        let _ = self.ui.take_frame();
        self.text.finish_frame();
    }

    /// Acts on a node and draws one frame, without waiting for the daemon.
    fn act(&mut self, role: Role, name: &str, action: &UiAction) -> anyhow::Result<()> {
        let id = self
            .find(Some(role), name)
            .with_context(|| format!("no {name}"))?;
        self.ui.perform(id, action)?;
        self.frame();
        Ok(())
    }

    /// Every named node that lies wholly within a window of `size`.
    fn on_screen(&mut self, size: Size) -> Vec<(Role, String, Bounds)> {
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        let mut found = Vec::new();
        while let Some(id) = stack.pop() {
            let Some(node) = tree.get(id) else {
                continue;
            };
            stack.extend(node.children.iter().copied());
            let b = node.bounds;
            if let Some(name) = &node.name
                && b.size.width > 0.0
                && b.size.height > 0.0
                && b.min_x() >= 0.0
                && b.min_y() >= 0.0
                && b.max_x() <= size.width
                && b.max_y() <= size.height
            {
                let bounds = [b.min_x(), b.min_y(), b.max_x(), b.max_y()];
                found.push((node.role, name.trim_end().to_owned(), bounds));
            }
        }
        found
    }

    fn wait_frames(
        &mut self,
        what: &str,
        mut done: impl FnMut(&mut Self) -> bool,
    ) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.frame();
            if done(self) {
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "never {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

const SIX_WINDOW: Size = Size::new(1920.0, 1200.0);

/// The composer of each of the six panes, in chat order, if all are on screen.
/// The last chat is the selected one, whose controls carry no title.
fn composers(nodes: &[(Role, String, Bounds)]) -> Option<Vec<Bounds>> {
    (0..6)
        .map(|i| {
            let label = if i == 5 {
                "Message".to_owned()
            } else {
                format!("Message Pane {i}")
            };
            nodes
                .iter()
                .find(|(role, name, _)| *role == Role::TextField && *name == label)
                .map(|(_, _, bounds)| *bounds)
        })
        .collect()
}

/// The panes showing a text that `matches`: those whose composer is the first
/// one below it in its column. Text outside every pane is ignored.
fn panes_showing(
    nodes: &[(Role, String, Bounds)],
    composers: &[Bounds],
    matches: impl Fn(&str) -> bool,
) -> Vec<usize> {
    let mut panes: Vec<usize> = nodes
        .iter()
        .filter(|(role, name, _)| *role != Role::TextField && matches(name))
        .filter_map(|(_, _, [left, top, right, bottom])| {
            let (x, y) = ((left + right) / 2.0, (top + bottom) / 2.0);
            composers
                .iter()
                .enumerate()
                .filter(|(_, c)| c[0] <= x && x <= c[2] && y < c[1])
                .min_by(|a, b| a.1[1].total_cmp(&b.1[1]))
                .map(|(pane, _)| pane)
        })
        .collect();
    panes.sort_unstable();
    panes.dedup();
    panes
}

/// Whether each pane shows its own whole reply, and nothing else of that stream
/// is shown in any pane.
fn replies_are_isolated(window: &mut LaidOut, replies: &[String]) -> bool {
    let nodes = window.on_screen(SIX_WINDOW);
    let Some(composers) = composers(&nodes) else {
        return false;
    };
    replies.iter().enumerate().all(|(i, reply)| {
        let stream = format!("stream{i}:");
        panes_showing(&nodes, &composers, |name| name == reply) == [i]
            && panes_showing(&nodes, &composers, |name| {
                name.starts_with(&stream) && name != reply
            })
            .is_empty()
    })
}

#[test]
fn six_panes_stream_at_once_and_one_is_cancelled_alone() -> anyhow::Result<()> {
    const CANCELLED: usize = 2;
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let ids: Vec<_> = (0..6).map(chat).collect();
    index.save(&ids)?;
    let daemon = Daemon::default();
    {
        let mut histories = daemon.0.lock().map_err(|_| anyhow!("poisoned"))?;
        for (i, &id) in ids.iter().enumerate() {
            let title = format!("Pane {i}");
            let events = histories.entry(id).or_default();
            append(events, id, Event::ConversationCreated { title });
        }
    }
    let transport = daemon.clone();
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || {
            let mut controller = Controller::new(transport, index, None)?;
            for i in 0..5 {
                controller.open_beside(chat(i));
            }
            Ok(controller)
        },
        rexcode_ui::ui::Store::in_memory(),
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));
    ui.set_viewport(SIX_WINDOW);
    let mut window = LaidOut {
        ui,
        timers,
        layout: view::LayoutState::new(taffy_layout::TaffyEngine::new()),
        text: view::TextCache::new(graphics::RecordingTextSystem),
        start: Instant::now(),
    };
    window.wait_frames("mounted six loaded panes", |window| {
        composers(&window.on_screen(SIX_WINDOW)).is_some()
            && (0..5).all(|i| window.offers(&format!("Send to Pane {i}")))
    })?;

    for i in 0..6 {
        let (field, send) = if i == 5 {
            ("Message".to_owned(), "Send".to_owned())
        } else {
            (format!("Message Pane {i}"), format!("Send to Pane {i}"))
        };
        let typed = UiAction::TypeText {
            text: format!("question {i}"),
        };
        window.act(Role::TextField, &field, &typed)?;
        window.act(Role::Button, &send, &UiAction::Click)?;
    }
    window.wait_frames("showed six questions", |window| {
        let nodes = window.on_screen(SIX_WINDOW);
        composers(&nodes).is_some_and(|composers| {
            (0..6).all(|i| {
                let question = format!("question {i}");
                panes_showing(&nodes, &composers, |name| name == question) == [i]
            })
        })
    })?;
    for i in 0..6 {
        assert_eq!(
            daemon.sent(&format!("Pane {i}"))?,
            [format!("question {i}")]
        );
    }

    let mut replies: Vec<String> = (0..6).map(|i| format!("stream{i}:")).collect();
    for (i, reply) in replies.iter().enumerate() {
        daemon.reply(&format!("Pane {i}"), reply)?;
    }
    window.wait_frames("started six replies", |window| {
        replies_are_isolated(window, &replies)
    })?;
    for round in 0..3 {
        for (i, reply) in replies.iter_mut().enumerate() {
            let delta = format!(" p{i}r{round}");
            daemon.reply(&format!("Pane {i}"), &delta)?;
            reply.push_str(&delta);
        }
        window.wait_frames("grew six replies", |window| {
            replies_are_isolated(window, &replies)
        })?;
    }
    for i in 0..6 {
        assert!(
            !daemon.interrupted(&format!("Pane {i}"))?,
            "still in flight"
        );
    }

    window.act(
        Role::Button,
        &format!("Interrupt pane Pane {CANCELLED}"),
        &UiAction::Click,
    )?;
    let only_one_interrupted = |window: &mut LaidOut| {
        let nodes = window.on_screen(SIX_WINDOW);
        composers(&nodes).is_some_and(|composers| {
            panes_showing(&nodes, &composers, |name| name == "Interrupted") == [CANCELLED]
        })
    };
    window.wait_frames("showed one interruption", only_one_interrupted)?;
    for round in 3..6 {
        for (i, reply) in replies.iter_mut().enumerate() {
            if i != CANCELLED {
                let delta = format!(" p{i}r{round}");
                daemon.reply(&format!("Pane {i}"), &delta)?;
                reply.push_str(&delta);
            }
        }
        window.wait_frames("kept the other replies growing", |window| {
            replies_are_isolated(window, &replies)
        })?;
    }
    assert!(only_one_interrupted(&mut window));
    for i in 0..6 {
        assert_eq!(daemon.interrupted(&format!("Pane {i}"))?, i == CANCELLED);
    }
    Ok(())
}

#[test]
fn six_visible_panes_follow_ten_thousand_messages_each() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let index = Index::new(dir.path().join("list.json"));
    let ids: Vec<_> = (0..6).map(chat).collect();
    index.save(&ids)?;
    let daemon = Daemon::default();
    let reply = MessageId::new(NonZeroU128::MAX);
    {
        let mut histories = daemon.0.lock().map_err(|_| anyhow!("poisoned"))?;
        for (i, &id) in ids.iter().enumerate() {
            let events = histories.entry(id).or_default();
            append(
                events,
                id,
                Event::ConversationCreated {
                    title: format!("Pane {i}"),
                },
            );
            append(
                events,
                id,
                Event::CommandAccepted {
                    command_id: command(99),
                    command: Command::SendMessage {
                        message_id: MessageId::new(NonZeroU128::MIN),
                        text: format!("old {i} / 0"),
                    },
                },
            );
            for n in 0..10_000 {
                append(
                    events,
                    id,
                    Event::MessageAppended {
                        message_id: MessageId::new(NonZeroU128::MIN.saturating_add(n)),
                        text: format!("old {i} / {n}"),
                    },
                );
            }
            append(
                events,
                id,
                Event::AssistantDelta {
                    message_id: reply,
                    command_id: command(99),
                    text: format!("tail {i}"),
                },
            );
        }
    }
    let transport = daemon.clone();
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || {
            let mut controller = Controller::new(transport, index, None)?;
            for i in 0..5 {
                controller.open_beside(chat(i));
            }
            Ok(controller)
        },
        rexcode_ui::ui::Store::in_memory(),
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));
    ui.set_viewport(Size::new(1920.0, 1200.0));
    let mut layout = view::LayoutState::new(taffy_layout::TaffyEngine::new());
    let mut text = view::TextCache::new(graphics::RecordingTextSystem);
    let start = Instant::now();
    for suffix in ["", "!", "!!"] {
        if !suffix.is_empty() {
            let mut histories = daemon.0.lock().map_err(|_| anyhow!("poisoned"))?;
            for &id in &ids {
                append(
                    histories.entry(id).or_default(),
                    id,
                    Event::AssistantDelta {
                        message_id: reply,
                        command_id: command(99),
                        text: "!".into(),
                    },
                );
            }
        }
        loop {
            ui.complete_task(timers.try_recv()?, Box::new(()));
            ui.update(start.elapsed());
            ui.layout(&mut layout, &mut text);
            let _ = ui.take_frame();
            text.finish_frame();
            let tree = ui.semantic_tree();
            let mut stack: Vec<_> = tree.root().into_iter().collect();
            let mut tails = Vec::new();
            let mut labels = Vec::new();
            let mut mounted = 0;
            while let Some(id) = stack.pop() {
                if let Some(node) = tree.get(id) {
                    if let Some(label) = &node.name {
                        labels.push(label);
                        if label.starts_with("tail ")
                            && node.bounds.size.height > 0.0
                            && node.bounds.min_y() >= 0.0
                            && node.bounds.max_y() <= 1200.0
                            && node.bounds.min_x() >= 0.0
                            && node.bounds.max_x() <= 1920.0
                        {
                            tails.push(label.trim_end().to_owned());
                        }
                        if label.starts_with("old ") {
                            mounted += 1;
                        }
                    }
                    stack.extend(node.children.iter().copied());
                }
            }
            ensure!(mounted < 500, "mounted {mounted} old messages");
            if (0..6).all(|i| tails.contains(&format!("tail {i}{suffix}"))) {
                break;
            }
            ensure!(
                start.elapsed() < Duration::from_secs(12),
                "did not reach {suffix:?}: {tails:?}, {mounted} old rows {labels:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(())
}
