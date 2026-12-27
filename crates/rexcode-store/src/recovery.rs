//! Startup handling for commands interrupted by a host restart.

use std::collections::BTreeMap;

use anyhow::Result;
use rexcode_protocol::{CommandId, ConversationId, Event, Outcome};
use rusqlite::Connection;

use crate::journal;

const UNRESOLVED_REASON: &str = "host restarted before an outcome was recorded";

/// Records an unresolved outcome for every command that has none.
pub(crate) fn mark_pending_unresolved(connection: &Connection) -> Result<()> {
    for (conversation, commands) in pending_commands(connection)? {
        let mut head = journal::head_state(connection, conversation)?;
        for command_id in commands {
            let event = Event::OutcomeRecorded {
                command_id,
                outcome: Outcome::Unresolved {
                    reason: UNRESOLVED_REASON.to_owned(),
                },
            };
            journal::record(connection, &mut head, event)?;
        }
    }
    Ok(())
}

/// Pending command IDs per conversation, in acceptance order.
fn pending_commands(connection: &Connection) -> Result<BTreeMap<ConversationId, Vec<CommandId>>> {
    let mut statement = connection.prepare(
        "SELECT conversation_id, command_id FROM commands
         WHERE pending = 1
         ORDER BY conversation_id, sequence",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut pending = BTreeMap::<ConversationId, Vec<CommandId>>::new();
    for row in rows {
        let (conversation, command_id) = row?;
        pending
            .entry(conversation.parse()?)
            .or_default()
            .push(command_id.parse()?);
    }
    Ok(pending)
}
