//! Global deduplication and rejection without partial writes.

mod support;

use anyhow::Result;
use rexcode_protocol::*;
use support::*;

#[test]
fn command_ids_are_unique_across_conversations() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut store = directory.open()?;
    store.submit(send(1, 2, "hello")?)?;
    let conflict = ProtocolError::CommandIdConflict(command_id(2)?);

    assert_eq!(
        protocol_error(store.submit(send(9, 2, "hello")?))?,
        conflict
    );
    let accepted = Event::CommandAccepted {
        command_id: command_id(2)?,
        command: send(9, 2, "hello")?.command,
    };
    assert_eq!(
        protocol_error(store.append(conversation(9)?, accepted))?,
        conflict
    );
    assert_eq!(
        store.replay(conversation(9)?, Sequence::START)?,
        Replay::Events(Vec::new())
    );
    Ok(())
}

#[test]
fn separate_handles_share_deduplication() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut first = directory.open()?;
    let mut second = directory.open()?;

    assert!(matches!(
        first.submit(send(1, 2, "hello")?)?,
        Submission::Accepted(_)
    ));
    assert!(matches!(
        second.submit(send(1, 2, "hello")?)?,
        Submission::Duplicate(_)
    ));
    Ok(())
}

#[test]
fn rejected_writes_change_nothing() -> Result<()> {
    let directory = TestDirectory::new()?;
    let mut store = directory.open()?;
    let id = conversation(1)?;
    store.submit(send(1, 2, "hello")?)?;
    store.append(id, outcome(2, Outcome::Succeeded)?)?;
    let before = store.replay(id, Sequence::START)?;

    assert_eq!(
        protocol_error(store.append(id, outcome(2, Outcome::Cancelled)?))?,
        ProtocolError::OutcomeAlreadyRecorded(command_id(2)?)
    );
    assert_eq!(
        protocol_error(store.append(id, outcome(5, Outcome::Succeeded)?))?,
        ProtocolError::UnknownCommand(command_id(5)?)
    );
    let mut unsupported = send(1, 6, "hello")?;
    unsupported.version = ProtocolVersion(PROTOCOL_VERSION.0 + 1);
    assert_eq!(
        protocol_error(store.submit(unsupported.clone()))?,
        ProtocolError::UnsupportedVersion(unsupported.version)
    );
    assert_eq!(store.replay(id, Sequence::START)?, before);
    Ok(())
}
