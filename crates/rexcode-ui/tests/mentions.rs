use std::num::NonZeroU128;

use anyhow::{Context, bail};
use rexcode_protocol::*;
use rexcode_ui::model::{Model, Reference, compose_message, split_message};
use rexcode_ui::worker::{Job, Update};

fn command(value: u128) -> anyhow::Result<CommandId> {
    Ok(CommandId::new(NonZeroU128::new(value).context("zero ID")?))
}

fn id(value: u128) -> anyhow::Result<ConversationId> {
    Ok(command(value)?.to_string().parse()?)
}

/// Titled chats 1, 2 and 3, with chat 1 selected.
fn chats() -> anyhow::Result<(Model, [ConversationId; 3])> {
    let ids = [id(1)?, id(2)?, id(3)?];
    let mut model = Model::new(ids);
    for (conversation, title) in ids.into_iter().zip(["Here", "Long [chat]", "Other"]) {
        model.apply(Update::Polled {
            conversation,
            result: Ok(Response::Replay(Replay::Events(vec![EventEnvelope {
                version: PROTOCOL_VERSION,
                conversation,
                sequence: Sequence(1),
                event: Event::ConversationCreated {
                    title: title.into(),
                },
            }]))),
        });
    }
    model.open(ids[0]);
    Ok((model, ids))
}

fn sent_text(job: &Job) -> anyhow::Result<&str> {
    match job {
        Job::Submit {
            request:
                Request::Submit(CommandEnvelope {
                    command: Command::SendMessage { text, .. },
                    ..
                }),
            ..
        } => Ok(text),
        _ => bail!("not a message"),
    }
}

fn receipt(conversation: ConversationId) -> anyhow::Result<Update> {
    Ok(Update::Submitted {
        conversation,
        result: Ok(Response::Submitted(Submission::Accepted(Receipt {
            command_id: command(9)?,
            sequence: Sequence(2),
        }))),
    })
}

fn attached(model: &Model, chat: ConversationId) -> anyhow::Result<Vec<ConversationId>> {
    let chat = model.conversation(chat).context("chat")?;
    Ok(chat.attached().iter().map(|r| r.id).collect())
}

#[test]
fn a_message_names_attached_chats_by_title_and_id_only() -> anyhow::Result<()> {
    let (mut model, [here, long, _]) = chats()?;
    assert!(!model.attach(here, here));
    assert!(model.attach(here, long));
    assert!(!model.attach(here, long));
    model.set_draft("Compare with");
    let job = model.send(command(9)?)?;
    assert_eq!(
        sent_text(&job)?,
        format!("Compare with\n\nChats attached:\n- [Long (chat)](rexcode-chat:{long})")
    );
    Ok(())
}

#[test]
fn a_failed_send_keeps_chips_and_retries_the_same_text() -> anyhow::Result<()> {
    let (mut model, [here, long, other]) = chats()?;
    model.attach(here, long);
    model.set_draft("hi");
    let first = model.send(command(9)?)?;
    assert!(!model.attach(here, other), "no changes while sending");
    model.detach(here, long);
    model.apply(Update::Submitted {
        conversation: here,
        result: Err("lost".into()),
    });
    assert_eq!(attached(&model, here)?, [long]);
    assert_eq!(model.retry(), Some(first));
    model.apply(receipt(here)?);
    assert_eq!(attached(&model, here)?, []);
    assert_eq!(model.conversation(here).context("chat")?.draft(), "");
    Ok(())
}

#[test]
fn side_panes_send_only_their_own_chips_and_keep_them_until_receipt() -> anyhow::Result<()> {
    let (mut model, [here, long, other]) = chats()?;
    model.attach(here, long);
    model.set_draft("hi");
    assert_eq!(attached(&model, other)?, []);
    model.open(other);
    let job = model.send_to(here, command(9)?)?;
    let (body, refs) = split_message(sent_text(&job)?);
    assert_eq!(body, "hi");
    assert_eq!(refs.iter().map(|r| r.id).collect::<Vec<_>>(), [long]);
    assert_eq!(attached(&model, here)?, [long]);
    model.apply(receipt(here)?);
    assert!(attached(&model, here)?.is_empty());
    Ok(())
}

#[test]
fn a_moved_draft_takes_its_chips() -> anyhow::Result<()> {
    let (mut model, [here, long, other]) = chats()?;
    model.attach(here, long);
    model.move_draft();
    assert!(model.has_lifted_draft());
    assert_eq!(attached(&model, here)?, []);
    model.open(other);
    model.set_draft("First");
    model.move_draft();
    assert_eq!(attached(&model, other)?, [long]);
    assert_eq!(model.conversation(other).context("chat")?.draft(), "First");
    Ok(())
}

#[test]
fn only_a_well_formed_list_is_read_back() -> anyhow::Result<()> {
    let references = vec![Reference {
        id: id(2)?,
        title: "a".into(),
    }];
    for draft in ["", "words", "words\n"] {
        let text = compose_message(draft, &references);
        assert_eq!(split_message(&text), (draft, references.clone()));
    }
    for text in [
        "Chats attached:\n- [a](rexcode-chat:nope)",
        "x\n\nChats attached:\n- [a](zeron-chat:1)",
        "plain",
    ] {
        assert_eq!(split_message(text), (text, Vec::new()));
    }
    Ok(())
}

#[test]
fn invalid_transfers_leave_both_drafts_available() -> anyhow::Result<()> {
    let (mut model, [here, other, third]) = chats()?;
    model.attach(here, other);
    model.set_draft("moved");
    model.move_draft();
    model.open(other);
    model.set_draft("keep");
    model.move_draft();
    assert!(model.has_lifted_draft());
    assert_eq!(model.conversation(other).context("chat")?.draft(), "keep");
    model.open(third);
    let refs = (4..12)
        .map(|n| {
            Ok(Reference {
                id: id(n)?,
                title: n.to_string(),
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    model.restore_draft(&compose_message("full", &refs));
    model.move_draft();
    assert!(model.has_lifted_draft());
    assert_eq!(attached(&model, third)?.len(), 8);
    model.open(here);
    model.move_draft();
    assert_eq!(attached(&model, here)?, [other]);
    Ok(())
}
