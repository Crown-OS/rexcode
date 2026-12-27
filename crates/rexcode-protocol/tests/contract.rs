use std::num::NonZeroU128;

use rexcode_protocol::*;

fn value(n: u128) -> NonZeroU128 {
    match NonZeroU128::new(n) {
        Some(id) => id,
        None => panic!("zero test ID"),
    }
}

fn conversation() -> ConversationId {
    ConversationId::new(value(1))
}

fn command_id() -> CommandId {
    CommandId::new(value(2))
}

fn send(text: &str) -> CommandEnvelope {
    CommandEnvelope {
        version: PROTOCOL_VERSION,
        id: command_id(),
        conversation: conversation(),
        command: Command::SendMessage {
            message_id: MessageId::new(value(3)),
            text: text.to_owned(),
        },
    }
}

fn outcome(outcome: Outcome) -> Event {
    Event::OutcomeRecorded {
        command_id: command_id(),
        outcome,
    }
}

fn unresolved() -> Outcome {
    Outcome::Unresolved {
        reason: "host restarted".to_owned(),
    }
}

/// Three events: acceptance, message, outcome.
fn journal() -> Result<Journal, ProtocolError> {
    let mut journal = Journal::new(conversation());
    journal.submit(send("hello"))?;
    journal.append(Event::MessageAppended {
        message_id: MessageId::new(value(3)),
        text: "hello".to_owned(),
    })?;
    journal.append(outcome(Outcome::Succeeded))?;
    Ok(journal)
}

fn events(journal: &Journal) -> Result<Vec<EventEnvelope>, ProtocolError> {
    match journal.replay_after(Sequence::START)? {
        Replay::Events(events) => Ok(events),
        Replay::Snapshot { .. } => panic!("journal was compacted"),
    }
}

#[test]
fn ids_round_trip_and_reject_other_forms() -> Result<(), ProtocolError> {
    let id = command_id();
    assert_eq!(id.to_string().parse(), Ok(id));
    for text in ["", "2", &"0".repeat(32), &"A".repeat(32), &"g".repeat(32)] {
        assert_eq!(text.parse::<CommandId>(), Err(ParseIdError));
    }
    Ok(())
}

#[test]
fn receipt_does_not_imply_an_outcome() -> Result<(), ProtocolError> {
    let mut journal = Journal::new(conversation());
    let receipt = Receipt {
        command_id: command_id(),
        sequence: Sequence(1),
    };
    assert_eq!(
        journal.submit(send("hello")),
        Ok(Submission::Accepted(receipt))
    );
    let record = journal
        .head()
        .command(command_id())
        .ok_or(ProtocolError::UnknownCommand(command_id()))?;
    assert_eq!(record.receipt, receipt);
    assert_eq!(record.outcome, None);
    Ok(())
}

#[test]
fn retries_are_deduplicated_even_after_compaction() -> Result<(), ProtocolError> {
    let mut journal = journal()?;
    journal.compact(Sequence(3))?;

    let Ok(Submission::Duplicate(record)) = journal.submit(send("hello")) else {
        panic!("expected a duplicate");
    };
    assert_eq!(record.receipt.sequence, Sequence(1));
    assert_eq!(record.outcome, Some(Outcome::Succeeded));
    assert_eq!(
        journal.submit(send("changed")),
        Err(ProtocolError::CommandIdConflict(command_id()))
    );
    assert_eq!(journal.head().through(), Sequence(3));
    Ok(())
}

#[test]
fn only_an_unresolved_outcome_can_be_replaced() -> Result<(), ProtocolError> {
    let mut journal = Journal::new(conversation());
    journal.submit(send("hello"))?;
    journal.append(outcome(unresolved()))?;
    journal.append(outcome(Outcome::Succeeded))?;

    for next in [unresolved(), Outcome::Cancelled] {
        assert_eq!(
            journal.append(outcome(next)),
            Err(ProtocolError::OutcomeAlreadyRecorded(command_id()))
        );
    }
    assert_eq!(journal.head().through(), Sequence(3));
    Ok(())
}

#[test]
fn reconnect_from_every_position_matches_the_head() -> Result<(), ProtocolError> {
    let full = journal()?;
    let history = events(&full)?;

    for compacted in 0..=3 {
        let mut journal = full.clone();
        journal.compact(Sequence(compacted))?;
        for seen in 0..=3 {
            let mut client = ConversationState::new(conversation());
            for event in &history[..seen] {
                client.apply(event)?;
            }
            let replay = journal.replay_after(client.through())?;
            let needs_snapshot = (seen as u64) < compacted;
            assert_eq!(matches!(replay, Replay::Snapshot { .. }), needs_snapshot);
            client.resume(&replay)?;
            assert_eq!(&client, journal.head());
        }
    }
    Ok(())
}

#[test]
fn duplicates_are_ignored_and_gaps_change_nothing() -> Result<(), ProtocolError> {
    let history = events(&journal()?)?;
    let mut client = ConversationState::new(conversation());
    assert_eq!(client.apply(&history[0]), Ok(Applied::Changed));
    assert_eq!(client.apply(&history[0]), Ok(Applied::Duplicate));

    let before = client.clone();
    let gap = ProtocolError::SequenceGap {
        expected: Sequence(2),
        found: Sequence(3),
    };
    assert_eq!(client.apply(&history[2]), Err(gap));
    let partial = Replay::Events(vec![history[1].clone(), history[1].clone()]);
    client.resume(&partial)?;
    assert_eq!(client.through(), Sequence(2));

    let mut client = before.clone();
    let broken = Replay::Events(vec![history[1].clone(), {
        let mut event = history[2].clone();
        event.sequence = Sequence(9);
        event
    }]);
    assert!(client.resume(&broken).is_err());
    assert_eq!(client, before);
    Ok(())
}

#[test]
fn unsupported_versions_are_rejected() -> Result<(), ProtocolError> {
    let version = ProtocolVersion(PROTOCOL_VERSION.0 + 1);
    let error = ProtocolError::UnsupportedVersion(version);
    let mut journal = journal()?;

    let mut command = send("hello");
    command.version = version;
    assert_eq!(journal.submit(command), Err(error));

    let mut event = events(&journal)?[0].clone();
    event.version = version;
    let mut client = ConversationState::new(conversation());
    assert_eq!(client.apply(&event), Err(error));

    let mut snapshot = journal.head().snapshot();
    snapshot.version = version;
    let replay = Replay::Snapshot {
        snapshot,
        events: Vec::new(),
    };
    assert_eq!(client.resume(&replay), Err(error));
    Ok(())
}

#[test]
fn invalid_positions_and_conversations_are_rejected() -> Result<(), ProtocolError> {
    let mut journal = journal()?;
    let ahead = ProtocolError::CursorAhead {
        head: Sequence(3),
        requested: Sequence(4),
    };
    assert_eq!(journal.replay_after(Sequence(4)), Err(ahead));
    assert_eq!(journal.compact(Sequence(4)), Err(ahead));

    let other = ConversationId::new(value(9));
    let mut client = ConversationState::new(other);
    assert_eq!(
        client.apply(&events(&journal)?[0]),
        Err(ProtocolError::WrongConversation(conversation()))
    );

    let replay = Replay::Snapshot {
        snapshot: ConversationState::new(conversation()).snapshot(),
        events: Vec::new(),
    };
    let mut current = journal.head().clone();
    assert!(matches!(
        current.resume(&replay),
        Err(ProtocolError::StaleSnapshot { .. })
    ));
    Ok(())
}

#[test]
fn stream_round_trips_across_snapshot() -> Result<(), Box<dyn std::error::Error>> {
    let mut journal = Journal::new(conversation());
    journal.submit(send("hi"))?;
    for text in ["你", "好"] {
        journal.append(Event::AssistantDelta {
            message_id: MessageId::new(value(4)),
            command_id: command_id(),
            text: text.into(),
        })?;
    }
    journal.compact(Sequence(2))?;
    let wire = serde_json::to_string(&journal.replay_after(Sequence::START)?)?;
    assert!(wire.contains(&command_id().to_string()));
    let mut client = ConversationState::new(conversation());
    client.resume(&serde_json::from_str(&wire)?)?;
    assert_eq!(client.messages()[0].text, "你好");
    Ok(())
}

#[test]
fn six_histories_accept_ten_thousand_messages_each() -> Result<(), ProtocolError> {
    std::thread::scope(|scope| {
        let mut panes = Vec::new();
        for pane in 1..=6 {
            panes.push(scope.spawn(move || -> Result<(), ProtocolError> {
                let conversation = ConversationId::new(value(pane));
                let mut state = ConversationState::new(conversation);
                for seq in 1..=10_000 {
                    state.apply(&EventEnvelope {
                        version: PROTOCOL_VERSION,
                        conversation,
                        sequence: Sequence(seq),
                        event: Event::MessageAppended {
                            message_id: MessageId::new(value(seq.into())),
                            text: format!("pane {pane} message {seq}"),
                        },
                    })?;
                }
                assert_eq!(state.messages().len(), 10_000);
                let restored: ConversationState =
                    serde_json::from_slice(&serde_json::to_vec(&state).unwrap_or_default())
                        .unwrap_or_else(|err| panic!("invalid history: {err}"));
                assert_eq!(state, restored);
                Ok(())
            }));
        }
        for pane in panes {
            pane.join()
                .unwrap_or_else(|err| std::panic::resume_unwind(err))?;
        }
        Ok(())
    })
}
