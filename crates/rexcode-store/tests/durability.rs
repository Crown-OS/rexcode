//! Restart, compaction and migration behaviour.

mod support;

use anyhow::Result;
use rexcode_protocol::*;
use rexcode_store::Store;
use support::*;

/// Three events: acceptance, message, outcome.
fn record_turn(store: &mut Store) -> Result<()> {
    store.submit(send(1, 2, "hello")?)?;
    store.append(conversation(1)?, message(2, "hello 👋")?)?;
    store.append(conversation(1)?, outcome(2, Outcome::Succeeded)?)?;
    Ok(())
}

#[test]
fn events_and_receipts_survive_restart() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut store = directory.open()?;
    record_turn(&mut store)?;
    let before = store.replay(conversation(1)?, Sequence::START)?;
    drop(store);

    let mut store = directory.open()?;
    assert_eq!(store.replay(conversation(1)?, Sequence::START)?, before);
    let Submission::Duplicate(record) = store.submit(send(1, 2, "hello")?)? else {
        anyhow::bail!("expected a duplicate");
    };
    assert_eq!(record.receipt.sequence, Sequence(1));
    assert_eq!(record.outcome, Some(Outcome::Succeeded));
    assert_eq!(
        store.append(conversation(1)?, message(3, "next")?)?,
        Sequence(4)
    );
    Ok(())
}

#[test]
fn reconnect_from_every_position_after_compaction_and_restart() -> Result<()> {
    let directory = TestDirectory::new()?;
    let id = conversation(1)?;
    let mut store = directory.open()?;
    record_turn(&mut store)?;
    let Replay::Events(history) = store.replay(id, Sequence::START)? else {
        anyhow::bail!("expected events before compaction");
    };
    store.compact(id)?;
    store.compact(id)?;
    store.append(id, message(3, "after compaction")?)?;
    drop(store);

    let store = directory.open()?;
    let head = client_state(&store, id)?;
    assert_eq!(head.through(), Sequence(4));
    for seen in 0..=history.len() {
        let mut client = ConversationState::new(id);
        for event in &history[..seen] {
            client.apply(event)?;
        }
        let replay = store.replay(id, client.through())?;
        assert_eq!(matches!(replay, Replay::Snapshot { .. }), seen < 3);
        client.resume(&replay)?;
        assert_eq!(client, head);
    }
    assert_eq!(store.replay(id, Sequence(4))?, Replay::Events(Vec::new()));
    Ok(())
}

#[test]
fn compaction_keeps_duplicate_detection() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut store = directory.open()?;
    record_turn(&mut store)?;
    store.compact(conversation(1)?)?;
    drop(store);

    let mut store = directory.open()?;
    assert!(matches!(
        store.submit(send(1, 2, "hello")?)?,
        Submission::Duplicate(_)
    ));
    let conflict = ProtocolError::CommandIdConflict(command_id(2)?);
    assert_eq!(
        protocol_error(store.submit(send(1, 2, "changed")?))?,
        conflict
    );
    assert_eq!(
        protocol_error(store.submit(send(9, 2, "hello")?))?,
        conflict
    );
    assert_eq!(
        protocol_error(store.append(conversation(1)?, message(2, "again")?))?,
        ProtocolError::DuplicateMessage(message_id(2)?)
    );
    Ok(())
}

#[test]
fn unknown_conversations_are_empty_and_cursors_are_checked() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut store = directory.open()?;
    let id = conversation(7)?;
    store.compact(id)?;
    assert_eq!(
        store.replay(id, Sequence::START)?,
        Replay::Events(Vec::new())
    );
    assert_eq!(
        protocol_error(store.replay(id, Sequence(1)))?,
        ProtocolError::CursorAhead {
            head: Sequence::START,
            requested: Sequence(1),
        }
    );
    Ok(())
}

#[test]
fn a_newer_schema_is_refused() -> Result<()> {
    let directory = TestDirectory::new()?;
    drop(directory.open()?);
    let connection = rusqlite::Connection::open(directory.database())?;
    connection.pragma_update(None, "user_version", 99)?;
    drop(connection);

    assert!(directory.open().is_err());
    Ok(())
}

#[test]
fn provider_sessions_are_local_and_survive_schema_upgrade() -> Result<()> {
    let dir = TestDirectory::new()?;
    let id = conversation(1)?;
    drop(dir.open()?);
    let db = rusqlite::Connection::open(dir.database())?;
    db.execute_batch("DROP TABLE provider_sessions; PRAGMA user_version=1;")?;
    drop(db);
    let mut store = dir.open()?;
    assert_eq!(store.session(id, "claude")?, None);
    store.remember_session(id, "claude", "session-a", dir.database().as_path())?;
    store.remember_session(id, "claude", "session-b", dir.database().as_path())?;
    drop(store);
    let store = dir.open()?;
    assert_eq!(store.session(id, "claude")?.as_deref(), Some("session-b"));
    assert_eq!(store.session_directory(id, "claude")?, Some(dir.database()));
    assert_eq!(store.session(id, "codex")?, None);
    assert_eq!(store.session(conversation(2)?, "claude")?, None);
    Ok(())
}
