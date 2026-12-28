//! A first prompt: its chat is made, and it is sent only once that chat exists.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use rexcode_protocol::{
    Command, CommandEnvelope, ConversationId, Event, EventEnvelope, PROTOCOL_VERSION, Receipt,
    Replay, Request, Response, Sequence, Submission,
};
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;

#[derive(Clone, Copy, Default)]
enum Creation {
    #[default]
    Accept,
    Reject,
    Lose,
}

#[derive(Default)]
struct State {
    creation: Creation,
    /// Whether subscriptions report the chats that were made.
    visible: bool,
    created: Vec<(ConversationId, String)>,
    submitted: Vec<CommandEnvelope>,
}

#[derive(Clone, Default)]
struct Daemon(Arc<Mutex<State>>);

impl Daemon {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sent(&self) -> Vec<(ConversationId, String)> {
        let state = self.state();
        state
            .submitted
            .iter()
            .filter_map(|e| match &e.command {
                Command::SendMessage { text, .. } => Some((e.conversation, text.clone())),
                _ => None,
            })
            .collect()
    }
}

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut state = self.state();
        Ok(match request {
            Request::Subscribe {
                conversation,
                after,
                ..
            } => {
                let title = state
                    .created
                    .iter()
                    .find(|(id, _)| id == conversation)
                    .filter(|_| state.visible && after.0 == 0)
                    .map(|(_, title)| title.clone());
                Response::Replay(Replay::Events(
                    title
                        .map(|title| EventEnvelope {
                            version: PROTOCOL_VERSION,
                            conversation: *conversation,
                            sequence: Sequence(1),
                            event: Event::ConversationCreated { title },
                        })
                        .into_iter()
                        .collect(),
                ))
            }
            Request::Submit(envelope) => {
                state.submitted.push(envelope.clone());
                if let Command::CreateConversation { title } = &envelope.command {
                    match state.creation {
                        Creation::Accept => {
                            state.created.push((envelope.conversation, title.clone()))
                        }
                        Creation::Reject => return Ok(Response::Error("rejected".into())),
                        Creation::Lose => bail!("no receipt"),
                    }
                }
                Response::Submitted(Submission::Accepted(Receipt {
                    command_id: envelope.id,
                    sequence: Sequence(1),
                }))
            }
        })
    }
}

fn launch() -> anyhow::Result<(Controller, Daemon, tempfile::TempDir)> {
    let directory = tempfile::tempdir()?;
    let daemon = Daemon::default();
    let index = Index::new(directory.path().join("list.json"));
    let controller = Controller::new(daemon.clone(), index, None)?.with_project(directory.path());
    Ok((controller, daemon, directory))
}

fn until(controller: &mut Controller, done: impl Fn(&Controller) -> bool) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(controller) {
        ensure!(Instant::now() < deadline, "no update");
        controller.tick();
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

/// Long enough for anything wrongly due to be sent.
fn settle(controller: &mut Controller) {
    for _ in 0..30 {
        controller.tick();
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn selected(controller: &Controller) -> anyhow::Result<ConversationId> {
    controller.model().selected().context("no chat selected")
}

fn draft(controller: &Controller, id: ConversationId) -> anyhow::Result<&str> {
    Ok(controller.model().conversation(id).context("chat")?.draft())
}

fn loaded(controller: &Controller, id: ConversationId) -> bool {
    let chat = controller.model().conversation(id);
    chat.is_some_and(|c| c.loaded() && !c.is_sending())
}

fn failed(controller: &Controller, id: ConversationId) -> bool {
    let chat = controller.model().conversation(id);
    chat.is_some_and(|c| c.submission_error().is_some())
}

#[test]
fn the_prompt_is_sent_once_and_only_after_the_chat_exists() -> anyhow::Result<()> {
    let (mut controller, daemon, _directory) = launch()?;
    assert!(!controller.start_prompt(" \n ".into()));
    let text = format!("\n  Start   the release {}\nwith care", "é".repeat(100));
    assert!(controller.start_prompt(text.clone()));
    let id = selected(&controller)?;
    assert!(!controller.start_prompt(text.clone()));
    until(&mut controller, |c| loaded(c, id))?;
    settle(&mut controller);
    assert!(daemon.sent().is_empty());
    assert_eq!(draft(&controller, id)?, text);
    assert_eq!(controller.model().conversation_ids(), [id]);

    daemon.state().visible = true;
    until(&mut controller, |c| draft(c, id).is_ok_and(str::is_empty))?;
    settle(&mut controller);
    assert_eq!(daemon.sent(), [(id, text)]);
    let title = controller
        .model()
        .conversation(id)
        .and_then(|c| c.title())
        .context("title")?;
    assert!(title.starts_with("Start the release é") && title.ends_with('…'));
    assert_eq!(title.chars().count(), 60);
    Ok(())
}

#[test]
fn rapid_starts_keep_their_own_prompts_while_the_user_is_elsewhere() -> anyhow::Result<()> {
    let (mut controller, daemon, _directory) = launch()?;
    assert!(controller.start_prompt("one".into()));
    let one = selected(&controller)?;
    assert!(controller.start_prompt("two".into()));
    let two = selected(&controller)?;
    until(&mut controller, |c| loaded(c, one) && loaded(c, two))?;
    controller.deselect();
    settle(&mut controller);
    assert!(daemon.sent().is_empty());

    daemon.state().visible = true;
    until(&mut controller, |_| daemon.sent().len() == 2)?;
    settle(&mut controller);
    let mut sent = daemon.sent();
    sent.sort();
    let mut expected = vec![(one, "one".to_owned()), (two, "two".to_owned())];
    expected.sort();
    assert_eq!(sent, expected);
    assert_eq!(controller.model().selected(), None);
    Ok(())
}

#[test]
fn an_edited_or_replaced_draft_is_never_sent() -> anyhow::Result<()> {
    let (mut controller, daemon, _directory) = launch()?;
    assert!(controller.start_prompt("first".into()));
    let id = selected(&controller)?;
    controller.set_draft("something else");
    // Changing it back does not stage it again.
    controller.set_draft("first");
    daemon.state().visible = true;
    until(&mut controller, |c| {
        c.model().conversation(id).is_some_and(|x| x.can_send())
    })?;
    settle(&mut controller);
    assert!(daemon.sent().is_empty());
    assert_eq!(draft(&controller, id)?, "first");
    Ok(())
}

#[test]
fn a_rejected_or_unconfirmed_chat_keeps_the_draft_and_is_asked_for_again() -> anyhow::Result<()> {
    for creation in [Creation::Reject, Creation::Lose] {
        let (mut controller, daemon, _directory) = launch()?;
        daemon.state().creation = creation;
        daemon.state().visible = true;
        assert!(controller.start_prompt("keep me".into()));
        let id = selected(&controller)?;
        until(&mut controller, |c| failed(c, id))?;
        settle(&mut controller);
        assert!(controller.error().is_some());
        assert!(daemon.sent().is_empty());
        assert_eq!(draft(&controller, id)?, "keep me");

        daemon.state().creation = Creation::Accept;
        assert!(controller.start_prompt("keep me".into()));
        until(&mut controller, |_| !daemon.sent().is_empty())?;
        settle(&mut controller);
        assert_eq!(daemon.sent(), [(id, "keep me".to_owned())]);
        assert_eq!(controller.model().conversation_ids(), [id]);
        let state = daemon.state();
        assert_eq!(state.submitted[0], state.submitted[1]);
    }
    Ok(())
}

#[test]
fn retrying_creation_by_hand_does_not_send() -> anyhow::Result<()> {
    let (mut controller, daemon, _directory) = launch()?;
    daemon.state().creation = Creation::Lose;
    assert!(controller.start_prompt("wait for me".into()));
    let id = selected(&controller)?;
    until(&mut controller, |c| failed(c, id))?;
    {
        let mut state = daemon.state();
        state.creation = Creation::Accept;
        state.visible = true;
    }
    controller.retry_chat(id);
    until(&mut controller, |c| {
        c.model().conversation(id).is_some_and(|x| x.can_send())
    })?;
    settle(&mut controller);
    assert!(daemon.sent().is_empty());
    assert_eq!(draft(&controller, id)?, "wait for me");
    Ok(())
}
