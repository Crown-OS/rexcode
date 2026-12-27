//! Startup recovery of commands without an outcome.

mod support;

use anyhow::{Context, Result};
use rexcode_protocol::*;
use rexcode_store::Store;
use support::*;

fn recorded_outcome(store: &Store, conversation_number: u128, command: u128) -> Result<Outcome> {
    let state = client_state(store, conversation(conversation_number)?)?;
    let record = state
        .command(command_id(command)?)
        .context("missing command")?;
    record.outcome.clone().context("missing outcome")
}

#[test]
fn recovery_marks_only_pending_commands_and_is_repeatable() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut store = directory.open()?;
    store.submit(send(1, 2, "finished")?)?;
    store.append(conversation(1)?, outcome(2, Outcome::Succeeded)?)?;
    store.submit(send(1, 3, "pending")?)?;
    store.submit(send(1, 4, "also pending")?)?;
    store.submit(send(9, 5, "pending and compacted")?)?;
    store.compact(conversation(9)?)?;
    drop(store);

    let mut store = directory.open()?;
    store.recover()?;
    assert_eq!(recorded_outcome(&store, 1, 2)?, Outcome::Succeeded);
    for (conversation_number, command) in [(1, 3), (1, 4), (9, 5)] {
        assert!(matches!(
            recorded_outcome(&store, conversation_number, command)?,
            Outcome::Unresolved { .. }
        ));
    }
    let first = client_state(&store, conversation(1)?)?;
    let second = client_state(&store, conversation(9)?)?;
    assert_eq!(first.through(), Sequence(6));
    assert_eq!(second.through(), Sequence(2));

    store.recover()?;
    drop(store);
    let mut store = directory.open()?;
    store.recover()?;
    assert_eq!(client_state(&store, conversation(1)?)?, first);
    assert_eq!(client_state(&store, conversation(9)?)?, second);
    Ok(())
}

#[test]
fn an_unresolved_command_is_not_repeated_and_can_be_reconciled() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut store = directory.open()?;
    store.submit(send(1, 2, "hello")?)?;
    store.recover()?;

    assert!(matches!(
        store.submit(send(1, 2, "hello")?)?,
        Submission::Duplicate(_)
    ));
    store.append(conversation(1)?, outcome(2, Outcome::Succeeded)?)?;
    assert_eq!(recorded_outcome(&store, 1, 2)?, Outcome::Succeeded);
    Ok(())
}
