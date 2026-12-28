//! Follow-ups queued behind a running turn: when they go, and when they wait.

use std::num::NonZeroU128;

use anyhow::Context;
use rexcode_protocol::*;
use rexcode_ui::model::{Conversation, Model};
use rexcode_ui::worker::{Job, Update};

fn command(value: u128) -> CommandId {
    CommandId::new(NonZeroU128::MIN.saturating_add(value))
}

struct Chat {
    model: Model,
    id: ConversationId,
    sequence: u64,
}

impl Chat {
    /// A loaded chat with turn 1 running.
    fn running() -> anyhow::Result<Self> {
        let id: ConversationId = command(100).to_string().parse()?;
        let mut chat = Self {
            model: Model::new([id]),
            id,
            sequence: 0,
        };
        chat.event(Event::ConversationCreated { title: "t".into() });
        chat.accept(command(1))?;
        Ok(chat)
    }

    fn event(&mut self, event: Event) {
        self.sequence += 1;
        let envelope = EventEnvelope {
            version: PROTOCOL_VERSION,
            conversation: self.id,
            sequence: Sequence(self.sequence),
            event,
        };
        self.model.apply(Update::Polled {
            conversation: self.id,
            result: Ok(Response::Replay(Replay::Events(vec![envelope]))),
        });
    }

    fn accept(&mut self, turn: CommandId) -> anyhow::Result<()> {
        self.event(Event::CommandAccepted {
            command_id: turn,
            command: Command::SendMessage {
                message_id: turn.to_string().parse()?,
                text: "go".into(),
            },
        });
        Ok(())
    }

    fn end(&mut self, turn: CommandId, outcome: Outcome) {
        self.event(Event::OutcomeRecorded {
            command_id: turn,
            outcome,
        });
    }

    fn receipt(&mut self, id: CommandId) {
        self.model.apply(Update::Submitted {
            conversation: self.id,
            result: Ok(Response::Submitted(Submission::Accepted(Receipt {
                command_id: id,
                sequence: Sequence(self.sequence),
            }))),
        });
    }

    fn queue(&mut self, text: &str) -> bool {
        self.model.set_draft(text);
        self.model.enqueue(self.id, true)
    }

    fn chat(&self) -> anyhow::Result<&Conversation> {
        self.model.conversation(self.id).context("chat")
    }

    fn waiting(&self) -> anyhow::Result<Vec<&str>> {
        let items = self.chat()?.queue().items();
        Ok(items.iter().map(|item| item.text.as_str()).collect())
    }

    fn deliver(&mut self, id: CommandId) -> anyhow::Result<String> {
        match self.model.deliver(self.id, id)? {
            Job::Submit {
                request:
                    Request::Submit(CommandEnvelope {
                        command: Command::SendMessage { text, .. },
                        ..
                    }),
                ..
            } => Ok(text),
            job => anyhow::bail!("unexpected {job:?}"),
        }
    }
}

#[test]
fn follow_ups_go_one_at_a_time_after_success() -> anyhow::Result<()> {
    let mut chat = Chat::running()?;
    assert!(chat.queue("first") && chat.queue("second"));
    assert_eq!(chat.chat()?.draft(), "");
    assert!(chat.model.deliverable().is_empty());

    chat.end(command(1), Outcome::Succeeded);
    // What is typed now goes behind the queue.
    chat.model.set_draft("third");
    assert!(!chat.chat()?.can_send() && chat.chat()?.can_queue());
    assert_eq!(chat.deliver(command(2))?, "first");
    assert!(chat.deliver(command(3)).is_err());
    assert_eq!(chat.chat()?.draft(), "third", "delivery leaves the draft");

    chat.receipt(command(2));
    assert!(
        chat.model.deliverable().is_empty(),
        "not until the turn ends"
    );
    chat.accept(command(2))?;
    chat.end(command(2), Outcome::Succeeded);
    assert_eq!(chat.deliver(command(3))?, "second");
    Ok(())
}

#[test]
fn any_other_outcome_pauses_until_resumed() -> anyhow::Result<()> {
    for outcome in [
        Outcome::Cancelled,
        Outcome::Failed(Failure {
            code: "x".into(),
            message: "no".into(),
        }),
        Outcome::Unresolved {
            reason: "lost".into(),
        },
    ] {
        let mut chat = Chat::running()?;
        chat.queue("later");
        chat.end(command(1), outcome);
        assert!(chat.chat()?.queue().paused());
        assert!(chat.model.deliverable().is_empty());
        chat.model.set_draft("by hand");
        assert!(chat.chat()?.can_send(), "a paused queue blocks nothing");
        chat.model.resume_queue(chat.id);
        assert_eq!(chat.deliver(command(2))?, "later");
    }
    Ok(())
}

#[test]
fn interrupting_pauses_even_if_the_turn_then_succeeds() -> anyhow::Result<()> {
    let mut chat = Chat::running()?;
    chat.queue("later");
    chat.model.interrupt(command(5))?;
    chat.end(command(1), Outcome::Succeeded);
    chat.receipt(command(5));
    assert!(chat.chat()?.queue().paused());
    assert!(chat.model.deliverable().is_empty());
    Ok(())
}

#[test]
fn an_unconfirmed_delivery_returns_to_the_queue_when_discarded() -> anyhow::Result<()> {
    let mut chat = Chat::running()?;
    chat.queue("one");
    chat.queue("two");
    chat.end(command(1), Outcome::Succeeded);
    chat.deliver(command(2))?;
    chat.model.apply(Update::Submitted {
        conversation: chat.id,
        result: Err("offline".into()),
    });
    assert!(chat.chat()?.queue().paused());
    chat.model.discard_chat(chat.id);
    assert_eq!(chat.waiting()?, ["one", "two"]);
    assert!(chat.model.deliverable().is_empty());
    Ok(())
}

#[test]
fn queued_messages_are_edited_and_removed() -> anyhow::Result<()> {
    let mut chat = Chat::running()?;
    chat.queue("one");
    chat.queue("two");
    let ids: Vec<u64> = chat.chat()?.queue().items().iter().map(|m| m.id).collect();
    chat.model.edit_queued(chat.id, ids[0]);
    chat.end(command(1), Outcome::Succeeded);
    assert!(chat.model.deliverable().is_empty(), "being edited");

    chat.model
        .queue_mut(chat.id)
        .context("queue")?
        .set_edit("uno");
    chat.model.save_queued(chat.id);
    assert_eq!(chat.waiting()?, ["uno", "two"]);
    chat.model
        .queue_mut(chat.id)
        .context("queue")?
        .remove(ids[0]);
    assert_eq!(chat.deliver(command(2))?, "two");
    Ok(())
}

#[test]
fn editing_another_message_cannot_release_the_first() -> anyhow::Result<()> {
    let mut chat = Chat::running()?;
    assert!(chat.queue("first") && chat.queue("second"));
    chat.model.edit_queued(chat.id, 1);
    chat.model
        .queue_mut(chat.id)
        .context("queue")?
        .set_edit("changed");
    chat.end(command(1), Outcome::Succeeded);
    chat.model.edit_queued(chat.id, 2);
    assert_eq!(chat.chat()?.queue().edit_body(), Some("changed"));
    assert!(chat.model.deliverable().is_empty());
    chat.model.save_queued(chat.id);
    assert_eq!(chat.deliver(command(2))?, "changed");
    Ok(())
}

#[test]
fn completion_inside_a_snapshot_releases_or_pauses_follow_ups() -> anyhow::Result<()> {
    for outcome in [Outcome::Succeeded, Outcome::Cancelled] {
        let mut chat = Chat::running()?;
        assert!(chat.queue("queued"));
        let turn = command(1);
        let mut state = ConversationState::new(chat.id);
        for (n, event) in [
            Event::ConversationCreated { title: "t".into() },
            Event::CommandAccepted {
                command_id: turn,
                command: Command::SendMessage {
                    message_id: turn.to_string().parse()?,
                    text: "go".into(),
                },
            },
            Event::OutcomeRecorded {
                command_id: turn,
                outcome: outcome.clone(),
            },
        ]
        .into_iter()
        .enumerate()
        {
            state.apply(&EventEnvelope {
                version: PROTOCOL_VERSION,
                conversation: chat.id,
                sequence: Sequence(n as u64 + 1),
                event,
            })?;
        }
        chat.model.apply(Update::Polled {
            conversation: chat.id,
            result: Ok(Response::Replay(Replay::Snapshot {
                snapshot: state.snapshot(),
                events: Vec::new(),
            })),
        });
        if outcome == Outcome::Succeeded {
            assert_eq!(chat.deliver(command(2))?, "queued");
        } else {
            assert!(chat.chat()?.queue().paused());
        }
    }
    Ok(())
}
