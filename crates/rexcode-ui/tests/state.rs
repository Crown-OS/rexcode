use std::num::NonZeroU128;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::model::{Author, Model, Row, Screen};
use rexcode_ui::tasks::{Dashboard, Status};
use rexcode_ui::worker::{Job, Transport, Update};

fn command(value: u128) -> anyhow::Result<CommandId> {
    Ok(CommandId::new(NonZeroU128::new(value).context("zero ID")?))
}

fn events(conversation: ConversationId, first: u64, events: Vec<Event>) -> Update {
    let envelopes = events
        .into_iter()
        .zip(first..)
        .map(|(event, sequence)| EventEnvelope {
            version: PROTOCOL_VERSION,
            conversation,
            sequence: Sequence(sequence),
            event,
        })
        .collect();
    Update::Polled {
        conversation,
        result: Ok(Response::Replay(Replay::Events(envelopes))),
    }
}

fn receipt(conversation: ConversationId, id: CommandId) -> Update {
    Update::Submitted {
        conversation,
        result: Ok(Response::Submitted(Submission::Accepted(Receipt {
            command_id: id,
            sequence: Sequence(1),
        }))),
    }
}

/// A model with one titled chat selected.
fn chat() -> anyhow::Result<(Model, ConversationId)> {
    let id: ConversationId = command(1)?.to_string().parse()?;
    let mut model = Model::new([id]);
    model.apply(events(
        id,
        1,
        vec![Event::ConversationCreated { title: "t".into() }],
    ));
    Ok((model, id))
}

fn accepted(id: CommandId, text: &str) -> anyhow::Result<Event> {
    Ok(Event::CommandAccepted {
        command_id: id,
        command: Command::SendMessage {
            message_id: id.to_string().parse()?,
            text: text.into(),
        },
    })
}

#[test]
fn opens_on_the_dashboard() {
    assert_eq!(Model::default().screen, Screen::Dashboard);
}

#[test]
fn failed_send_keeps_the_draft_and_retries_identically() -> anyhow::Result<()> {
    let (mut model, id) = chat()?;
    model.set_draft("hello");
    let first = model.send(command(2)?)?;
    assert!(model.send(command(3)?).is_err());
    assert!(model.retry().is_none());
    model.apply(Update::Submitted {
        conversation: id,
        result: Err("lost".into()),
    });
    let conversation = model.conversation(id).context("chat")?;
    assert_eq!(conversation.draft(), "hello");
    assert_eq!(conversation.submission_error(), Some("lost"));
    assert_eq!(model.retry(), Some(first));
    model.apply(receipt(id, command(2)?));
    assert_eq!(model.conversation(id).context("chat")?.draft(), "");
    Ok(())
}

#[test]
fn text_typed_while_sending_is_kept() -> anyhow::Result<()> {
    let (mut model, id) = chat()?;
    model.set_draft("one");
    model.send(command(2)?)?;
    model.set_draft("two");
    model.apply(receipt(id, command(2)?));
    assert_eq!(model.conversation(id).context("chat")?.draft(), "two");
    Ok(())
}

#[test]
fn polls_incrementally_and_streams_into_one_row() -> anyhow::Result<()> {
    let (mut model, id) = chat()?;
    let poll = Job::Poll {
        conversation: id,
        after: Sequence(1),
    };
    assert_eq!(model.polls(), vec![poll]);
    assert!(model.polls().is_empty());

    let turn = command(2)?;
    let reply: MessageId = command(9)?.to_string().parse()?;
    let delta = |text: &str| Event::AssistantDelta {
        message_id: reply,
        command_id: turn,
        text: text.into(),
    };
    model.apply(events(
        id,
        2,
        vec![
            accepted(turn, "hi")?,
            Event::MessageAppended {
                message_id: turn.to_string().parse()?,
                text: "hi".into(),
            },
            delta("he"),
        ],
    ));
    let conversation = model.conversation(id).context("chat")?;
    assert_eq!(conversation.running_turn(), Some(turn));
    model.apply(events(
        id,
        5,
        vec![
            delta("llo"),
            Event::OutcomeRecorded {
                command_id: turn,
                outcome: Outcome::Cancelled,
            },
        ],
    ));
    let conversation = model.conversation(id).context("chat")?;
    assert_eq!(conversation.running_turn(), None);
    assert!(matches!(
        conversation.rows().as_slice(),
        [
            Row::Message {
                author: Author::User,
                text: "hi",
                ..
            },
            Row::Message {
                author: Author::Assistant,
                text: "hello",
                ..
            },
            Row::Notice { unsent: None, .. },
        ]
    ));
    Ok(())
}

#[test]
fn rejected_turn_shows_the_unsent_text() -> anyhow::Result<()> {
    let (mut model, id) = chat()?;
    let turn = command(2)?;
    model.apply(events(
        id,
        2,
        vec![
            accepted(turn, "lost words")?,
            Event::OutcomeRecorded {
                command_id: turn,
                outcome: Outcome::Failed(Failure {
                    code: "dispatch".into(),
                    message: "turn in progress".into(),
                }),
            },
        ],
    ));
    assert!(matches!(
        model.conversation(id).context("chat")?.rows().as_slice(),
        [Row::Notice {
            unsent: Some("lost words"),
            ..
        }]
    ));
    Ok(())
}

#[test]
fn loaded_history_keeps_an_early_failure_above_later_turns() -> anyhow::Result<()> {
    let (mut model, id) = chat()?;
    let failed = command(2)?;
    let later = command(3)?;
    model.apply(events(
        id,
        2,
        vec![
            accepted(failed, "first")?,
            Event::OutcomeRecorded {
                command_id: failed,
                outcome: Outcome::Cancelled,
            },
            accepted(later, "second")?,
            Event::MessageAppended {
                message_id: later.to_string().parse()?,
                text: "second".into(),
            },
            Event::AssistantDelta {
                message_id: command(9)?.to_string().parse()?,
                command_id: later,
                text: "reply".into(),
            },
        ],
    ));
    assert!(matches!(
        model.conversation(id).context("chat")?.rows().as_slice(),
        [
            Row::Notice { .. },
            Row::Message { text: "second", .. },
            Row::Message { text: "reply", .. },
        ]
    ));
    Ok(())
}

#[test]
fn chat_list_survives_and_damage_is_not_overwritten() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("state/list.json");
    let index = Index::new(&path);
    assert!(index.load()?.is_empty());
    let id: ConversationId = command(1)?.to_string().parse()?;
    index.save(&[id])?;
    assert_eq!(index.load()?, vec![id]);

    std::fs::write(&path, "damaged")?;
    let (transport, _sent) = recorder();
    let mut controller = Controller::new(transport, Index::new(&path), None)?;
    assert!(controller.error().is_some());
    controller.create("new");
    assert_eq!(std::fs::read_to_string(&path)?, "damaged");
    Ok(())
}

#[test]
fn dashboard_distinguishes_missing_invalid_and_loaded() -> anyhow::Result<()> {
    assert_eq!(Dashboard::load(None), Dashboard::NoRun);
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("run.json");
    let load = || Dashboard::load(Some(path.clone().into_os_string()));
    assert!(matches!(load(), Dashboard::Unreadable(_)));
    std::fs::write(&path, r#"{"tasks":[{"id":"a"}]}"#)?;
    assert!(matches!(load(), Dashboard::Unreadable(_)));
    std::fs::write(
        &path,
        r#"{"tasks":[{"id":"a","title":"A","status":"running"}]}"#,
    )?;
    let Dashboard::Loaded(tasks) = load() else {
        bail!("run file was not loaded");
    };
    ensure!(tasks.len() == 1);
    assert_eq!(tasks[0].status, Status::Running);
    assert_eq!(tasks[0].critiques, None);
    Ok(())
}

struct Recorder(mpsc::Sender<Request>);

impl Transport for Recorder {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        self.0.send(request.clone())?;
        bail!("offline")
    }
}

fn recorder() -> (Recorder, mpsc::Receiver<Request>) {
    let (sender, receiver) = mpsc::channel();
    (Recorder(sender), receiver)
}

#[test]
fn controller_records_a_chat_and_reports_an_offline_daemon() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("list.json");
    let (transport, sent) = recorder();
    let mut controller = Controller::new(transport, Index::new(&path), None)?;
    controller.create("first");
    let id = controller.model().selected().context("no chat")?;
    assert_eq!(Index::new(&path).load()?, vec![id]);
    let request = sent.recv_timeout(Duration::from_secs(5))?;
    assert!(matches!(request, Request::Submit(_)));

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        controller.tick();
        let chat = controller.model().conversation(id).context("chat")?;
        if chat.submission_error() == Some("offline") {
            controller.discard();
            assert!(controller.model().selected().is_none());
            assert!(Index::new(&path).load()?.is_empty());
            return Ok(());
        }
        ensure!(Instant::now() < deadline, "no update");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn two_open_windows_keep_both_chats() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("list.json");
    let (first, _a) = recorder();
    let (second, _b) = recorder();
    let mut a = Controller::new(first, Index::new(&path), None)?;
    let mut b = Controller::new(second, Index::new(&path), None)?;
    a.create("first");
    b.create("second");
    assert_eq!(
        Index::new(path).load()?,
        vec![
            a.model().selected().context("a")?,
            b.model().selected().context("b")?
        ]
    );
    Ok(())
}

#[test]
fn moving_a_draft_keeps_existing_words_and_blank_lines() -> anyhow::Result<()> {
    let (mut model, first) = chat()?;
    model.move_draft();
    assert!(!model.has_lifted_draft());
    model.set_draft("Second 👋");
    model.move_draft();
    assert_eq!(model.conversation(first).context("first")?.draft(), "");
    let other = command(7)?.to_string().parse()?;
    model.open(other);
    model.set_draft("First");
    model.move_draft();
    assert_eq!(
        model.conversation(other).context("other")?.draft(),
        "First\n\nSecond 👋"
    );
    assert!(!model.has_lifted_draft());
    Ok(())
}

#[test]
fn transferred_draft_survives_reopening() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("list.json");
    let (transport, _sent) = recorder();
    let mut controller = Controller::new(transport, Index::new(&path), None)?;
    let id = command(22)?.to_string().parse()?;
    controller.open(id);
    controller.set_draft("recover me");
    controller.move_draft();
    drop(controller);
    let (transport, _sent) = recorder();
    let mut reopened = Controller::new(transport, Index::new(&path), None)?;
    reopened.move_draft();
    assert_eq!(
        reopened.model().conversation(id).context("chat")?.draft(),
        "recover me"
    );
    Ok(())
}
