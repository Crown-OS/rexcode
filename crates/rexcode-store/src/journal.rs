//! Row access for one conversation. Callers supply the transaction.

use anyhow::{Context, Result, bail};
use rexcode_protocol::{
    CommandId, ConversationId, ConversationState, Event, EventEnvelope, PROTOCOL_VERSION,
    ProtocolError, Sequence, Snapshot,
};
use rusqlite::{Connection, OptionalExtension, params};

/// The state at the compaction point, or an empty state if never compacted.
pub(crate) fn compacted_state(
    connection: &Connection,
    conversation: ConversationId,
) -> Result<ConversationState> {
    let stored: Option<String> = connection
        .query_row(
            "SELECT snapshot FROM snapshots WHERE conversation_id = ?1",
            [conversation.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(json) = stored else {
        return Ok(ConversationState::new(conversation));
    };
    let snapshot: Snapshot = serde_json::from_str(&json).context("unreadable snapshot")?;
    snapshot.version.check()?;
    if snapshot.state.conversation() != conversation {
        bail!("snapshot for {conversation} belongs to another conversation");
    }
    Ok(snapshot.state)
}

/// Retained events positioned after `after`, in order.
pub(crate) fn events_after(
    connection: &Connection,
    conversation: ConversationId,
    after: Sequence,
) -> Result<Vec<EventEnvelope>> {
    let mut statement = connection.prepare_cached(
        "SELECT envelope FROM events
         WHERE conversation_id = ?1 AND sequence > ?2
         ORDER BY sequence",
    )?;
    let rows = statement.query_map(
        params![conversation.to_string(), column_value(after)?],
        |row| row.get::<_, String>(0),
    )?;
    rows.map(|row| serde_json::from_str(&row?).context("unreadable event"))
        .collect()
}

/// The state after every recorded event.
pub(crate) fn head_state(
    connection: &Connection,
    conversation: ConversationId,
) -> Result<ConversationState> {
    let mut state = compacted_state(connection, conversation)?;
    for envelope in events_after(connection, conversation, state.through())? {
        state.apply(&envelope)?;
    }
    Ok(state)
}

/// The conversation that accepted a command, searching every conversation.
pub(crate) fn command_owner(connection: &Connection, id: CommandId) -> Result<Option<String>> {
    let owner = connection
        .query_row(
            "SELECT conversation_id FROM commands WHERE command_id = ?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(owner)
}

/// Validates `event` against `head`, advances `head` and writes the event.
/// The caller must discard the transaction and `head` on error.
pub(crate) fn record(
    connection: &Connection,
    head: &mut ConversationState,
    event: Event,
) -> Result<Sequence> {
    let next = head.through().0.checked_add(1);
    let sequence = next.map(Sequence).ok_or(ProtocolError::SequenceExhausted)?;
    let conversation = head.conversation();
    let envelope = EventEnvelope {
        version: PROTOCOL_VERSION,
        conversation,
        sequence,
        event,
    };
    head.apply(&envelope)?;

    let conversation = conversation.to_string();
    let position = column_value(sequence)?;
    match &envelope.event {
        Event::CommandAccepted { command_id, .. } => {
            if command_owner(connection, *command_id)?.is_some() {
                return Err(ProtocolError::CommandIdConflict(*command_id).into());
            }
            connection.execute(
                "INSERT INTO commands (command_id, conversation_id, sequence, pending)
                 VALUES (?1, ?2, ?3, 1)",
                params![command_id.to_string(), conversation, position],
            )?;
        }
        Event::OutcomeRecorded { command_id, .. } => {
            connection.execute(
                "UPDATE commands SET pending = 0 WHERE command_id = ?1",
                [command_id.to_string()],
            )?;
        }
        Event::AssistantDelta { .. }
        | Event::BoundConversationCreated { .. }
        | Event::ConversationCreated { .. }
        | Event::MessageAppended { .. } => {}
    }
    connection.execute(
        "INSERT INTO events (conversation_id, sequence, envelope) VALUES (?1, ?2, ?3)",
        params![conversation, position, serde_json::to_string(&envelope)?],
    )?;
    Ok(sequence)
}

/// SQLite integers are signed, so larger positions cannot be stored.
pub(crate) fn column_value(sequence: Sequence) -> Result<i64> {
    i64::try_from(sequence.0).context("event sequence exceeds the storable range")
}
