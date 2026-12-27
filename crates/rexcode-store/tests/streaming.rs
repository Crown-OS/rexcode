//! Appends against a cached head must match what the database holds.

mod support;

use anyhow::Result;
use rexcode_protocol::*;
use rexcode_store::Store;
use support::*;

fn delta(store: &mut Store, text: &str) -> Result<Sequence> {
    let event = Event::AssistantDelta {
        message_id: message_id(100)?,
        command_id: command_id(2)?,
        text: text.to_owned(),
    };
    store.append(conversation(1)?, event)
}

fn reply(store: &Store) -> Result<String> {
    let state = client_state(store, conversation(1)?)?;
    Ok(state.messages().iter().map(|m| m.text.as_str()).collect())
}

#[test]
fn many_deltas_are_recorded_in_order() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut store = directory.open()?;
    store.submit(send(1, 2, "hello")?)?;
    let mut expected = String::new();
    for index in 0..2_000_u64 {
        let text = format!("{index};");
        assert_eq!(delta(&mut store, &text)?, Sequence(index + 2));
        expected.push_str(&text);
    }
    assert_eq!(reply(&store)?, expected);
    drop(store);

    assert_eq!(reply(&directory.open()?)?, expected);
    Ok(())
}

#[test]
fn concurrent_handles_see_each_others_writes() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut first = directory.open()?;
    let mut second = directory.open()?;
    let id = conversation(1)?;
    first.submit(send(1, 2, "hello")?)?;

    assert_eq!(delta(&mut first, "a")?, Sequence(2));
    assert_eq!(delta(&mut second, "b")?, Sequence(3));
    assert_eq!(delta(&mut first, "c")?, Sequence(4));
    second.compact(id)?;
    assert_eq!(delta(&mut first, "d")?, Sequence(5));
    assert_eq!(delta(&mut second, "e")?, Sequence(6));
    first.compact(id)?;
    assert_eq!(delta(&mut second, "f")?, Sequence(7));
    assert_eq!(reply(&first)?, "abcdef");

    second.recover()?;
    assert_eq!(
        protocol_error(delta(&mut first, "g"))?,
        ProtocolError::OutcomeAlreadyRecorded(command_id(2)?)
    );
    assert_eq!(reply(&first)?, "abcdef");
    Ok(())
}

#[test]
fn a_failed_insert_does_not_leave_its_event_in_memory() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut store = directory.open()?;
    // Installed before the cache is warm, so only the rollback can clear it.
    rusqlite::Connection::open(directory.database())?.execute_batch(
        "CREATE TRIGGER refuse BEFORE INSERT ON events
         WHEN NEW.envelope LIKE '%refused%'
         BEGIN SELECT RAISE(ABORT, 'refused'); END",
    )?;
    store.submit(send(1, 2, "hello")?)?;
    delta(&mut store, "a")?;

    assert!(delta(&mut store, "refused").is_err());
    assert_eq!(delta(&mut store, "b")?, Sequence(3));
    assert_eq!(reply(&store)?, "ab");
    Ok(())
}

#[test]
fn a_conflict_found_after_applying_is_forgotten() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut store = directory.open()?;
    let id = conversation(1)?;
    store.submit(send(9, 3, "elsewhere")?)?;
    store.submit(send(1, 2, "hello")?)?;

    let taken = Event::CommandAccepted {
        command_id: command_id(3)?,
        command: send(1, 3, "elsewhere")?.command,
    };
    assert_eq!(
        protocol_error(store.append(id, taken))?,
        ProtocolError::CommandIdConflict(command_id(3)?)
    );
    assert_eq!(delta(&mut store, "a")?, Sequence(2));
    assert!(client_state(&store, id)?.command(command_id(3)?).is_none());
    Ok(())
}

#[test]
fn direct_sql_changes_invalidate_the_cache() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut store = directory.open()?;
    store.submit(send(1, 2, "hello")?)?;
    delta(&mut store, "a")?;
    let connection = rusqlite::Connection::open(directory.database())?;

    let stored: String = connection.query_row(
        "SELECT envelope FROM events WHERE sequence = 2",
        [],
        |row| row.get(0),
    )?;
    connection.execute("UPDATE events SET envelope = '' WHERE sequence = 2", [])?;
    assert!(delta(&mut store, "b").is_err());

    connection.execute(
        "UPDATE events SET envelope = ?1 WHERE sequence = 2",
        [stored],
    )?;
    assert_eq!(delta(&mut store, "b")?, Sequence(3));

    connection.execute("DELETE FROM events WHERE sequence = 3", [])?;
    assert_eq!(delta(&mut store, "c")?, Sequence(3));
    assert_eq!(reply(&store)?, "ac");
    Ok(())
}
