use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;

/// Titles every chat and accepts every command.
struct Daemon;

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        Ok(match request {
            Request::Subscribe {
                conversation,
                after,
                ..
            } => Response::Replay(Replay::Events(if after.0 == 0 {
                vec![EventEnvelope {
                    version: PROTOCOL_VERSION,
                    conversation: *conversation,
                    sequence: Sequence(1),
                    event: Event::ConversationCreated { title: "t".into() },
                }]
            } else {
                Vec::new()
            })),
            Request::Submit(envelope) => Response::Submitted(Submission::Accepted(Receipt {
                command_id: envelope.id,
                sequence: Sequence(2),
            })),
        })
    }
}

fn chats() -> anyhow::Result<[ConversationId; 2]> {
    Ok([
        "00000000000000000000000000000001".parse()?,
        "00000000000000000000000000000002".parse()?,
    ])
}

fn open(index: &Index) -> anyhow::Result<Controller> {
    Controller::new(Daemon, index.clone(), None)
}

fn draft(controller: &Controller, id: ConversationId) -> anyhow::Result<&str> {
    Ok(controller.model().conversation(id).context("chat")?.draft())
}

fn until(controller: &mut Controller, done: impl Fn(&Controller) -> bool) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(controller) {
        ensure!(Instant::now() < deadline, "no update");
        controller.tick();
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[test]
fn text_and_references_survive_a_restart_in_a_private_file() -> anyhow::Result<()> {
    let [a, b] = chats()?;
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    index.save(&[a, b])?;
    let file = directory.path().join("list.drafts");

    let mut first = open(&index)?;
    until(&mut first, |c| {
        [a, b].iter().all(|id| {
            c.model()
                .conversation(*id)
                .is_some_and(|chat| chat.title().is_some())
        })
    })?;
    first.set_draft_for(a, "half a thought 👋\n");
    // Typing alone does not touch the disk at once.
    assert!(!file.exists());
    first.attach(a, b);
    // Closing writes what the debounce still holds.
    drop(first);
    assert_eq!(
        std::fs::metadata(&file)?.permissions().mode() & 0o777,
        0o600
    );

    let second = open(&index)?;
    assert_eq!(draft(&second, a)?, "half a thought 👋\n");
    let chat = second.model().conversation(a).context("chat")?;
    assert_eq!(chat.attached().len(), 1);
    assert_eq!(chat.attached()[0].id, b);
    assert_eq!(draft(&second, b)?, "");
    Ok(())
}

#[test]
fn a_paused_draft_is_written_without_closing() -> anyhow::Result<()> {
    let [a, _] = chats()?;
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    index.save(&[a])?;
    let mut window = open(&index)?;
    window.set_draft_for(a, "still open");
    let file = directory.path().join("list.drafts");
    until(&mut window, |_| file.exists())?;
    assert_eq!(draft(&open(&index)?, a)?, "still open");
    Ok(())
}

#[test]
fn a_receipt_removes_the_saved_draft() -> anyhow::Result<()> {
    let [a, _] = chats()?;
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    index.save(&[a])?;
    let mut window = open(&index)?;
    until(&mut window, |c| {
        c.model()
            .conversation(a)
            .is_some_and(|chat| chat.title().is_some())
    })?;
    window.set_draft_for(a, "send me");
    assert!(window.flush_drafts());
    window.send_to(a);
    until(&mut window, |c| {
        c.model()
            .conversation(a)
            .is_some_and(|chat| chat.draft().is_empty())
    })?;
    drop(window);
    assert_eq!(draft(&open(&index)?, a)?, "");
    Ok(())
}

#[test]
fn windows_keep_each_others_drafts() -> anyhow::Result<()> {
    let [a, b] = chats()?;
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    index.save(&[a, b])?;
    let mut first = open(&index)?;
    let mut second = open(&index)?;
    first.set_draft_for(a, "from the first");
    assert!(first.flush_drafts());
    second.set_draft_for(b, "from the second");
    assert!(second.flush_drafts());
    let both = open(&index)?;
    assert_eq!(draft(&both, a)?, "from the first");
    assert_eq!(draft(&both, b)?, "from the second");

    // Clearing an old draft leaves the newer one of another window.
    second.set_draft_for(a, "newer");
    assert!(second.flush_drafts());
    first.set_draft_for(a, "");
    assert!(first.flush_drafts());
    assert_eq!(draft(&open(&index)?, a)?, "newer");

    second.set_draft_for(a, "");
    assert!(second.flush_drafts());
    assert_eq!(draft(&open(&index)?, a)?, "");
    Ok(())
}

#[test]
fn a_damaged_file_is_kept_and_holds_closing_only_once() -> anyhow::Result<()> {
    let [a, _] = chats()?;
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    index.save(&[a])?;
    let file = directory.path().join("list.drafts");
    std::fs::write(&file, "damaged")?;
    let mut window = open(&index)?;
    assert!(window.error().is_some());
    window.set_draft_for(a, "new words");
    assert!(!window.flush_drafts());
    assert!(window.error().is_some());
    assert!(window.flush_drafts());
    drop(window);
    assert_eq!(std::fs::read_to_string(file)?, "damaged");
    Ok(())
}

#[test]
fn restored_follow_ups_wait_for_explicit_resume() -> anyhow::Result<()> {
    let [a, b] = chats()?;
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    index.save(&[a, b])?;
    std::fs::write(
        directory.path().join("list.drafts"),
        format!(r#"{{"{a}":{{"queued":["first","second"]}}}}"#),
    )?;
    let mut c = open(&index)?;
    until(&mut c, |c| {
        c.model()
            .conversation(a)
            .is_some_and(|chat| chat.title().is_some())
    })?;
    c.remove_queued(a, 1);
    c.edit_queued(a, 2);
    c.set_queued_edit(a, "revised");
    c.save_queued(a);
    assert!(c.flush_drafts());
    drop(c);
    let c = open(&index)?;
    let q = c.model().conversation(a).context("chat")?.queue();
    assert!(q.paused());
    assert_eq!(q.items().len(), 1);
    assert_eq!(q.items()[0].text, "revised");
    Ok(())
}

#[test]
fn unconfirmed_follow_up_survives_shutdown() -> anyhow::Result<()> {
    struct Failing;
    impl Transport for Failing {
        fn send(&self, request: &Request) -> anyhow::Result<Response> {
            match request {
                Request::Submit(_) => anyhow::bail!("no receipt"),
                _ => Daemon.send(request),
            }
        }
    }
    let [id, _] = chats()?;
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    index.save(&[id])?;
    std::fs::write(
        directory.path().join("list.drafts"),
        format!(r#"{{"{id}":{{"queued":["unconfirmed","later"]}}}}"#),
    )?;
    let mut c = Controller::new(Failing, index.clone(), None)?;
    until(&mut c, |c| {
        c.model().conversation(id).is_some_and(|chat| chat.loaded())
    })?;
    c.resume_queue(id);
    until(&mut c, |c| {
        c.model()
            .conversation(id)
            .is_some_and(|chat| chat.submission_error().is_some())
    })?;
    c.set_draft("keep this too");
    assert!(c.flush_drafts());
    drop(c);
    let c = open(&index)?;
    let chat = c.model().conversation(id).context("chat")?;
    assert!(chat.queue().paused());
    assert_eq!(
        chat.queue()
            .items()
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["unconfirmed", "later"]
    );
    assert_eq!(chat.draft(), "keep this too");
    Ok(())
}
