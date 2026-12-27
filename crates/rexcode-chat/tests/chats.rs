mod support;

use anyhow::{Result, ensure};
use rexcode_chat::{ChatStore, DelegationStatus, Transport, arguments, new_id};
use rexcode_protocol::{ConversationId, Outcome};
use support::{Daemon, chat, store};

/// Delivers one message and ends its turn.
fn turn(
    store: &mut ChatStore,
    daemon: &Daemon,
    id: ConversationId,
    reply: &str,
    outcome: Outcome,
) -> Result<()> {
    store.flush(id, daemon)?;
    let item = store.queue(id)?[0].command_id;
    daemon.finish(id, item, Some(reply), outcome)?;
    store.flush(id, daemon)?;
    Ok(())
}

fn texts(store: &ChatStore, id: ConversationId) -> Result<Vec<String>> {
    Ok(store.history(id)?.into_iter().map(|m| m.text).collect())
}

#[test]
fn fork_stops_at_the_last_completed_turn() -> Result<()> {
    let (_directory, mut store) = store()?;
    let daemon = Daemon::default();
    let source = chat(&mut store, "source")?;
    store.enqueue(source, "one")?;
    turn(&mut store, &daemon, source, "first", Outcome::Succeeded)?;
    store.enqueue(source, "two")?;
    store.flush(source, &daemon)?;

    let fork: ConversationId = new_id()?.to_string().parse()?;
    let state = daemon.state(source)?;
    let origin = store.fork(&state, None, fork, "fork")?;
    assert_eq!(origin.chat, source);
    assert_eq!(store.chat(fork)?.forked_from, Some(origin));
    assert_eq!(texts(&store, fork)?, ["one", "first"]);
    assert_eq!(daemon.messages(source), ["one", "first", "two"]);

    // A fork of a fork keeps the inherited history.
    store.enqueue(fork, "three")?;
    let id = store.queue(fork)?[0].command_id;
    turn(&mut store, &daemon, fork, "third", Outcome::Succeeded)?;
    assert!(
        matches!(&daemon.state(fork)?.command(id).ok_or_else(|| anyhow::anyhow!("missing turn"))?.command,
        rexcode_protocol::Command::ContinueFork {history, ..} if history == "User: one\nAssistant: first\n")
    );
    let again: ConversationId = new_id()?.to_string().parse()?;
    store.fork(&daemon.state(fork)?, None, again, "again")?;
    assert_eq!(texts(&store, again)?, ["one", "first", "three", "third"]);
    Ok(())
}

#[test]
fn fork_needs_a_successful_turn() -> Result<()> {
    let (_directory, mut store) = store()?;
    let daemon = Daemon::default();
    let source = chat(&mut store, "source")?;
    store.enqueue(source, "one")?;
    turn(&mut store, &daemon, source, "partial", Outcome::Cancelled)?;
    let fork: ConversationId = new_id()?.to_string().parse()?;
    ensure!(
        store
            .fork(&daemon.state(source)?, None, fork, "fork")
            .is_err()
    );
    ensure!(store.chat(fork).is_err());
    Ok(())
}

#[test]
fn pins_archives_and_searches() -> Result<()> {
    let (_directory, mut store) = store()?;
    let daemon = Daemon::default();
    let first = chat(&mut store, "Alpha")?;
    let second = chat(&mut store, "Beta")?;
    store.set_pinned(second, true)?;
    assert_eq!(store.list(false)?[0].id, second);

    store.enqueue(first, "Find the NEEDLE")?;
    turn(&mut store, &daemon, first, "done", Outcome::Succeeded)?;
    assert_eq!(store.search("needle", false)?.len(), 1);
    store.set_archived(first, true)?;
    assert_eq!(store.list(false)?.len(), 1);
    assert!(store.search("needle", false)?.is_empty());
    assert_eq!(store.search("needle", true)?.len(), 1);
    assert_eq!(store.search("bet", false)?[0].message_id, None);
    Ok(())
}

#[test]
fn child_result_reaches_the_parent_once() -> Result<()> {
    let (_directory, mut store) = store()?;
    let daemon = Daemon::default();
    let parent = chat(&mut store, "parent")?;
    let child = store.delegate(parent, "investigate")?;
    turn(&mut store, &daemon, child, "found it", Outcome::Succeeded)?;

    let delegation = store.delegation(child)?;
    assert_eq!(delegation.status, DelegationStatus::Completed);
    assert_eq!(delegation.result.as_deref(), Some("found it"));
    ensure!(!store.complete(child, "found it")?);
    ensure!(store.complete(child, "different").is_err());
    store.flush(child, &daemon)?;
    let queue = store.queue(parent)?;
    assert_eq!(queue.len(), 1);
    ensure!(queue[0].text.ends_with("found it"));
    Ok(())
}

#[test]
fn child_waits_for_its_own_children() -> Result<()> {
    let (_directory, mut store) = store()?;
    let daemon = Daemon::default();
    let parent = chat(&mut store, "parent")?;
    let child = store.delegate(parent, "split")?;
    let grandchild = store.delegate(child, "part")?;
    turn(&mut store, &daemon, child, "waiting", Outcome::Succeeded)?;
    assert_eq!(store.delegation(child)?.status, DelegationStatus::Open);

    turn(
        &mut store,
        &daemon,
        grandchild,
        "part done",
        Outcome::Succeeded,
    )?;
    turn(&mut store, &daemon, child, "all done", Outcome::Succeeded)?;
    assert_eq!(store.delegation(child)?.result.as_deref(), Some("all done"));
    assert_eq!(store.queue(parent)?.len(), 1);
    Ok(())
}

#[test]
fn cancellation_reaches_descendants() -> Result<()> {
    let (_directory, mut store) = store()?;
    let daemon = Daemon::default();
    let parent = chat(&mut store, "parent")?;
    let child = store.delegate(parent, "running")?;
    let grandchild = store.delegate(child, "unsent")?;
    store.flush(child, &daemon)?;
    let running = store.queue(child)?[0].command_id;

    assert_eq!(store.cancel(parent)?, [child, grandchild]);
    assert!(store.cancel(parent)?.is_empty());
    assert!(store.queue(grandchild)?.is_empty());
    ensure!(store.complete(child, "late").is_err());
    ensure!(store.delegate(child, "more").is_err());

    ensure!(store.flush(child, &daemon)?.waiting);
    ensure!(store.flush(child, &daemon)?.waiting);
    assert_eq!(*daemon.interrupts.borrow(), [running]);
    daemon.finish(child, running, None, Outcome::Cancelled)?;
    store.flush(child, &daemon)?;
    assert!(store.queue(child)?.is_empty());
    assert!(store.queue(parent)?.is_empty());
    Ok(())
}

#[test]
fn command_line_round_trip() -> Result<()> {
    let (_directory, mut store) = store()?;
    let daemon = Daemon::default();
    daemon.offline.set(true);
    let mut run = |words: &[&str]| -> Result<String> {
        let mut out = Vec::new();
        let words = words.iter().map(|word| word.to_string());
        arguments::run(words, &mut store, &daemon, &mut out)?;
        Ok(String::from_utf8(out)?.trim().to_owned())
    };
    let id = run(&["new", "Title"])?;
    assert_eq!(run(&["save-draft", &id, "0", "--", "--text"])?, "1");
    let item = run(&["send-draft", &id, "1"])?;
    ensure!(run(&["queue", &id])?.starts_with(&item));
    ensure!(run(&["list"])?.contains("Title"));
    ensure!(run(&["flush", &id]).is_err());
    ensure!(run(&["list", "--turn"]).is_err());
    ensure!(run(&["nonsense"]).is_err());
    Ok(())
}

#[test]
fn cancelling_the_last_child_delivers_the_deferred_reply() -> Result<()> {
    let (_directory, mut store) = store()?;
    let daemon = Daemon::default();
    let parent = chat(&mut store, "parent")?;
    let child = store.delegate(parent, "split")?;
    let grandchild = store.delegate(child, "part")?;
    turn(&mut store, &daemon, child, "finished", Outcome::Succeeded)?;
    store.cancel(grandchild)?;
    store.cancel(grandchild)?;
    let results = store.queue(parent)?;
    assert_eq!(results.len(), 1);
    assert!(results[0].text.ends_with("finished"));
    Ok(())
}
