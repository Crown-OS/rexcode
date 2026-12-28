//! Bot profiles: kept across launches, with guidance staged but never sent.

use std::fs;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use rexcode_protocol::{Command, ConversationId, Request, Response};
use rexcode_ui::Controller;
use rexcode_ui::bots::{Bot, MAX_GUIDANCE};
use rexcode_ui::index::Index;
use rexcode_ui::new_chat::{Agent, Choice};
use rexcode_ui::worker::Transport;

/// Reports every command and answers nothing.
struct Capture(Sender<Command>);

impl Transport for Capture {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        if let Request::Submit(envelope) = request {
            let _ = self.0.send(envelope.command.clone());
        }
        bail!("daemon offline")
    }
}

fn launch(directory: &Path) -> anyhow::Result<(Controller, Receiver<Command>)> {
    let (sender, commands) = mpsc::channel();
    let index = Index::new(directory.join("list.json"));
    let controller = Controller::new(Capture(sender), index, None)?.with_project(directory);
    Ok((controller, commands))
}

fn bot(name: &str) -> Bot {
    Bot {
        name: name.into(),
        soul: "Be brief.".into(),
        memory: "Tests live in tests/.".into(),
        choice: Choice {
            agent: Some(Agent::Claude),
            model: "sonnet".into(),
        },
        ..Bot::default()
    }
}

fn selected(controller: &Controller) -> anyhow::Result<ConversationId> {
    controller.model().selected().context("no chat selected")
}

fn draft(controller: &Controller, id: ConversationId) -> anyhow::Result<&str> {
    let chat = controller
        .model()
        .conversation(id)
        .context("unknown chat")?;
    Ok(chat.draft())
}

fn created(commands: &Receiver<Command>) -> anyhow::Result<String> {
    match commands.recv_timeout(Duration::from_secs(5))? {
        Command::CreateBoundConversation { title, binding } => {
            assert_eq!(binding.provider, "claude");
            Ok(title)
        }
        other => bail!("unexpected command {other:?}"),
    }
}

#[test]
fn home_is_made_once_with_staged_guidance_and_kept_across_launches() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let (mut controller, commands) = launch(state.path())?;
    let id = controller.save_bot(bot("  Reviewer "))?;
    controller.open_bot(id)?;
    let home = selected(&controller)?;
    assert_eq!(created(&commands)?, "Reviewer");
    let guidance = "SOUL:\nBe brief.\n\nMEMORY:\nTests live in tests/.";
    assert_eq!(draft(&controller, home)?, guidance);

    controller.new_bot_chat(id, " Fix it ")?;
    let child = selected(&controller)?;
    assert_ne!(child, home);
    assert_eq!(created(&commands)?, "Fix it");
    assert_eq!(draft(&controller, child)?, guidance);

    controller.set_draft_for(home, "");
    controller.open_bot(id)?;
    assert_eq!(selected(&controller)?, home);
    assert_eq!(draft(&controller, home)?, "");
    controller.tick();
    assert!(controller.flush_drafts());
    drop(controller);
    // Only the two creations were submitted.
    assert!(commands.iter().next().is_none());

    let (mut controller, commands) = launch(state.path())?;
    assert_eq!(controller.bots()[0].home, Some(home));
    assert_eq!(controller.bots()[0].chats, [child]);
    controller.open_bot(id)?;
    assert_eq!(selected(&controller)?, home);
    assert_eq!(draft(&controller, child)?, guidance);
    drop(controller);
    assert!(commands.iter().next().is_none());
    Ok(())
}

#[test]
fn profiles_are_validated_and_edits_keep_chats() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let (mut controller, _commands) = launch(state.path())?;
    let id = controller.save_bot(bot("Reviewer"))?;
    assert!(controller.save_bot(bot("reviewer")).is_err());
    assert!(controller.save_bot(bot("  ")).is_err());
    assert!(controller.save_bot(bot("two\nlines")).is_err());
    let mut large = bot("Large");
    large.memory = "x".repeat(MAX_GUIDANCE + 1);
    assert!(controller.save_bot(large).is_err());
    assert_eq!(controller.bots().len(), 1);

    controller.open_bot(id)?;
    let home = selected(&controller)?;
    let mut edited = bot("Renamed");
    edited.id = id;
    assert_eq!(controller.save_bot(edited)?, id);
    assert_eq!(controller.bots()[0].name, "Renamed");
    assert_eq!(controller.bots()[0].home, Some(home));

    controller.delete_bot(id)?;
    assert!(controller.bots().is_empty());
    assert!(controller.model().conversation(home).is_some());
    assert!(controller.delete_bot(id).is_err());
    assert!(controller.save_bot(bot("Next"))? > id);
    Ok(())
}

#[test]
fn a_paused_bot_opens_its_home_but_gets_no_new_chat() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let (mut controller, _commands) = launch(state.path())?;
    let id = controller.save_bot(bot("Reviewer"))?;
    let mut paused = controller.bots()[0].clone();
    paused.paused = true;
    controller.save_bot(paused.clone())?;
    assert!(controller.open_bot(id).is_err());
    assert!(controller.new_bot_chat(id, "No").is_err());
    assert!(controller.model().conversation_ids().is_empty());

    paused.paused = false;
    controller.save_bot(paused.clone())?;
    controller.open_bot(id)?;
    let home = selected(&controller)?;
    paused.paused = true;
    controller.save_bot(paused)?;
    controller.open_bot(id)?;
    assert_eq!(selected(&controller)?, home);
    assert!(controller.new_bot_chat(id, "No").is_err());
    assert_eq!(controller.model().conversation_ids(), [home]);
    Ok(())
}

#[test]
fn a_damaged_or_invalid_file_is_never_replaced() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let file = state.path().join("list.bots");
    for damaged in ["not json", r#"{"last_id":0,"bots":[],"newer":1}"#] {
        fs::write(&file, damaged)?;
        let (mut controller, _commands) = launch(state.path())?;
        assert!(controller.error().is_some());
        assert!(controller.save_bot(bot("Reviewer")).is_err());
        assert!(controller.open_bot(1).is_err());
        assert_eq!(fs::read_to_string(&file)?, damaged);
    }
    Ok(())
}

#[test]
fn discarding_a_failed_creation_frees_the_home() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let (mut controller, _commands) = launch(state.path())?;
    let id = controller.save_bot(bot("Reviewer"))?;
    controller.open_bot(id)?;
    let home = selected(&controller)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while controller
        .model()
        .conversation(home)
        .context("unknown chat")?
        .submission_error()
        .is_none()
    {
        anyhow::ensure!(Instant::now() < deadline, "no failure reported");
        controller.tick();
        thread::sleep(Duration::from_millis(5));
    }
    controller.discard_chat(home);
    assert_eq!(controller.bots()[0].home, None);
    Ok(())
}

#[test]
fn oversized_profiles_are_rejected_before_replacement() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let path = state.path().join("list.bots");
    let file = fs::File::create(&path)?;
    file.set_len(9 * 1024 * 1024)?;
    let (mut controller, _) = launch(state.path())?;
    assert!(controller.save_bot(bot("Scout")).is_err());
    assert_eq!(fs::metadata(path)?.len(), 9 * 1024 * 1024);
    Ok(())
}
