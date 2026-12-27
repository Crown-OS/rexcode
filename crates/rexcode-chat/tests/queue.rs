mod support;

use anyhow::{Result, ensure};
use rexcode_chat::{ChatError, ChatStore, Conflict, Phase};
use rexcode_protocol::{Failure, Outcome};
use support::{Daemon, chat, store};

#[test]
fn drafts_and_queue_survive_reopening() -> Result<()> {
    let (directory, mut store) = store()?;
    let first = chat(&mut store, "first")?;
    let second = chat(&mut store, "second")?;
    assert_eq!(store.save_draft(first, 0, "one")?, 1);
    assert_eq!(store.save_draft(second, 0, "two")?, 1);
    let item = store.enqueue(first, "queued")?;
    drop(store);

    let store = ChatStore::open(directory.path().join("chat.sqlite3"))?;
    assert_eq!(store.draft(first)?.text, "one");
    assert_eq!(store.draft(second)?.text, "two");
    assert_eq!(store.item(item)?.phase, Phase::Queued);
    Ok(())
}

#[test]
fn stale_revisions_conflict() -> Result<()> {
    let (_directory, mut store) = store()?;
    let id = chat(&mut store, "chat")?;
    store.save_draft(id, 0, "one")?;
    let stale = store.save_draft(id, 0, "lost");
    ensure!(stale.is_err());
    assert_eq!(store.draft(id)?.text, "one");

    let item = store.send_draft(id, 1)?;
    assert_eq!(store.draft(id)?.revision, 2);
    assert_eq!(store.draft(id)?.text, "");
    ensure!(store.send_draft(id, 1).is_err());
    assert_eq!(store.queue(id)?.len(), 1);

    assert_eq!(store.edit(item, 1, "edited")?, 2);
    let Err(error) = store.remove(item, 1) else {
        anyhow::bail!("stale removal succeeded");
    };
    assert_eq!(
        error.downcast_ref(),
        Some(&ChatError::Conflict(Conflict {
            expected: 1,
            current: 2
        }))
    );
    store.remove(item, 2)?;
    assert!(store.queue(id)?.is_empty());
    Ok(())
}

#[test]
fn delivers_one_turn_at_a_time() -> Result<()> {
    let (_directory, mut store) = store()?;
    let daemon = Daemon::default();
    let id = chat(&mut store, "chat")?;
    let first = store.enqueue(id, "first")?;
    let second = store.enqueue(id, "second")?;
    let third = store.enqueue(id, "third")?;
    store.send_next(third, 1)?;
    store.send_next(first, 1)?;

    daemon.offline.set(true);
    ensure!(store.flush(id, &daemon).is_err());
    daemon.offline.set(false);
    ensure!(store.flush(id, &daemon)?.waiting);
    assert_eq!(daemon.messages(id), ["first"]);
    ensure!(store.edit(first, 2, "too late").is_err());

    daemon.finish(id, first, Some("reply"), Outcome::Succeeded)?;
    let report = store.flush(id, &daemon)?;
    assert_eq!(report.finished, 1);
    assert_eq!(daemon.messages(id), ["first", "reply", "third"]);
    assert_eq!(store.queue(id)?.len(), 2);
    assert_eq!(store.item(second)?.phase, Phase::Queued);
    Ok(())
}

#[test]
fn lost_response_does_not_repeat_the_message() -> Result<()> {
    let (_directory, mut store) = store()?;
    let daemon = Daemon::default();
    let id = chat(&mut store, "chat")?;
    let item = store.enqueue(id, "once")?;
    daemon.lose_response.set(true);
    ensure!(store.flush(id, &daemon).is_err());
    assert_eq!(store.item(item)?.phase, Phase::Sent);

    ensure!(store.flush(id, &daemon)?.waiting);
    daemon.finish(id, item, None, Outcome::Succeeded)?;
    assert_eq!(store.flush(id, &daemon)?.finished, 1);
    assert_eq!(daemon.messages(id), ["once"]);
    Ok(())
}

#[test]
fn unresolved_turn_blocks_until_retried() -> Result<()> {
    let (_directory, mut store) = store()?;
    let daemon = Daemon::default();
    let id = chat(&mut store, "chat")?;
    let item = store.enqueue(id, "risky")?;
    store.enqueue(id, "later")?;
    store.flush(id, &daemon)?;
    let reason = "restarted".to_owned();
    daemon.finish(id, item, None, Outcome::Unresolved { reason })?;

    for _ in 0..2 {
        let report = store.flush(id, &daemon)?;
        assert_eq!(report.blocked.as_deref(), Some("restarted"));
    }
    assert_eq!(daemon.messages(id), ["risky"]);
    let next = store.retry(item, 1)?;
    assert_ne!(next, item);
    store.flush(id, &daemon)?;
    assert_eq!(daemon.messages(id), ["risky", "risky"]);
    Ok(())
}

#[test]
fn busy_daemon_requeues_the_message() -> Result<()> {
    let (_directory, mut store) = store()?;
    let daemon = Daemon::default();
    let id = chat(&mut store, "chat")?;
    let item = store.enqueue(id, "wait")?;
    store.flush(id, &daemon)?;
    let failure = Failure {
        code: "dispatch".into(),
        message: "turn in progress".into(),
    };
    daemon.finish(id, item, None, Outcome::Failed(failure))?;
    ensure!(store.flush(id, &daemon)?.waiting);
    let queue = store.queue(id)?;
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].phase, Phase::Queued);
    assert_ne!(queue[0].command_id, item);
    Ok(())
}
