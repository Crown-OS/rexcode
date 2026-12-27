//! The durable offline queue.

use anyhow::Result;
use rexcode_protocol::{CommandId, ConversationId};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::store::{check_revision, load_chat, load_draft};
use crate::{ChatError, ChatStore, new_id};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Never handed to the daemon, or definitely rejected before running.
    Queued,
    /// Handed to the daemon; waiting for an outcome.
    Sent,
    /// Failed or unresolved. It holds back later messages until the user
    /// retries or removes it.
    Blocked(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueItem {
    pub command_id: CommandId,
    pub chat: ConversationId,
    pub revision: u64,
    pub text: String,
    pub phase: Phase,
}

impl ChatStore {
    /// Appends a message to the chat's queue.
    pub fn enqueue(&mut self, chat: ConversationId, text: &str) -> Result<CommandId> {
        let id = new_id()?;
        let transaction = self.write()?;
        load_chat(&transaction, chat)?;
        push(&transaction, chat, id, text)?;
        transaction.commit()?;
        Ok(id)
    }

    /// Queues the draft and clears it atomically.
    pub fn send_draft(&mut self, chat: ConversationId, expected: u64) -> Result<CommandId> {
        let id = new_id()?;
        let transaction = self.write()?;
        load_chat(&transaction, chat)?;
        let draft = load_draft(&transaction, chat)?;
        check_revision(expected, draft.revision)?;
        push(&transaction, chat, id, &draft.text)?;
        transaction.execute(
            "UPDATE drafts SET revision = revision + 1, text = '' WHERE chat = ?1",
            [chat.to_string()],
        )?;
        transaction.commit()?;
        Ok(id)
    }

    /// Messages in delivery order.
    pub fn queue(&self, chat: ConversationId) -> Result<Vec<QueueItem>> {
        let mut statement = self.connection.prepare(
            "SELECT command_id, chat, revision, text, phase, reason FROM queue
             WHERE chat = ?1 ORDER BY phase != 'sent', position",
        )?;
        let rows = statement.query_map([chat.to_string()], item_columns)?;
        rows.map(|row| parse_item(row?)).collect()
    }

    pub fn item(&self, id: CommandId) -> Result<QueueItem> {
        load_item(&self.connection, id)
    }

    /// Changes the text of a message that has not been sent.
    pub fn edit(&mut self, id: CommandId, expected: u64, text: &str) -> Result<u64> {
        if text.trim().is_empty() {
            return Err(ChatError::Empty.into());
        }
        let transaction = self.write()?;
        let item = load_item(&transaction, id)?;
        check_revision(expected, item.revision)?;
        if item.phase == Phase::Sent {
            return Err(ChatError::AlreadySent(id).into());
        }
        transaction.execute(
            "UPDATE queue SET text = ?2, revision = revision + 1 WHERE command_id = ?1",
            params![id.to_string(), text],
        )?;
        transaction.commit()?;
        Ok(expected + 1)
    }

    /// Removes a message from the queue. Removing a sent message only stops
    /// tracking it; the daemon may still run it.
    pub fn remove(&mut self, id: CommandId, expected: u64) -> Result<QueueItem> {
        let transaction = self.write()?;
        let item = load_item(&transaction, id)?;
        check_revision(expected, item.revision)?;
        delete(&transaction, id)?;
        transaction.commit()?;
        Ok(item)
    }

    /// Moves an unsent message ahead of the other unsent messages.
    pub fn send_next(&mut self, id: CommandId, expected: u64) -> Result<()> {
        let transaction = self.write()?;
        let item = load_item(&transaction, id)?;
        check_revision(expected, item.revision)?;
        if item.phase == Phase::Sent {
            return Err(ChatError::AlreadySent(id).into());
        }
        transaction.execute(
            "UPDATE queue SET revision = revision + 1, position = COALESCE(
                 (SELECT MIN(position) - 1 FROM queue WHERE chat = ?2 AND phase != 'sent'),
                 position)
             WHERE command_id = ?1",
            params![id.to_string(), item.chat.to_string()],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Queues a blocked message again under a new command ID. This may repeat
    /// an unresolved action, so only call it when the user asks.
    pub fn retry(&mut self, id: CommandId, expected: u64) -> Result<CommandId> {
        let transaction = self.write()?;
        let item = load_item(&transaction, id)?;
        check_revision(expected, item.revision)?;
        if !matches!(item.phase, Phase::Blocked(_)) {
            return Err(ChatError::NotBlocked(id).into());
        }
        let next = requeue(&transaction, id)?;
        transaction.commit()?;
        Ok(next)
    }
}

pub(crate) fn push(
    connection: &Connection,
    chat: ConversationId,
    id: CommandId,
    text: &str,
) -> Result<()> {
    if text.trim().is_empty() {
        return Err(ChatError::Empty.into());
    }
    connection.execute(
        "INSERT INTO queue (command_id, chat, position, revision, text, phase)
         VALUES (?1, ?2,
                 (SELECT COALESCE(MAX(position), 0) + 1 FROM queue WHERE chat = ?2),
                 1, ?3, 'queued')",
        params![id.to_string(), chat.to_string(), text],
    )?;
    Ok(())
}

/// Gives a rejected message a fresh command ID, keeping its place.
pub(crate) fn requeue(connection: &Connection, id: CommandId) -> Result<CommandId> {
    let next = new_id()?;
    connection.execute(
        "UPDATE queue SET command_id = ?2, revision = revision + 1,
             phase = 'queued', reason = NULL, interrupt_id = NULL
         WHERE command_id = ?1",
        params![id.to_string(), next.to_string()],
    )?;
    Ok(next)
}

pub(crate) fn delete(connection: &Connection, id: CommandId) -> Result<()> {
    connection.execute("DELETE FROM queue WHERE command_id = ?1", [id.to_string()])?;
    Ok(())
}

type ItemColumns = (String, String, i64, String, String, Option<String>);

fn item_columns(row: &Row<'_>) -> rusqlite::Result<ItemColumns> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn parse_item((id, chat, revision, text, phase, reason): ItemColumns) -> Result<QueueItem> {
    let phase = match phase.as_str() {
        "queued" => Phase::Queued,
        "sent" => Phase::Sent,
        "blocked" => Phase::Blocked(reason.unwrap_or_default()),
        other => anyhow::bail!("unknown queue phase {other}"),
    };
    Ok(QueueItem {
        command_id: id.parse()?,
        chat: chat.parse()?,
        revision: u64::try_from(revision)?,
        text,
        phase,
    })
}

pub(crate) fn load_item(connection: &Connection, id: CommandId) -> Result<QueueItem> {
    let columns = connection
        .query_row(
            "SELECT command_id, chat, revision, text, phase, reason FROM queue
             WHERE command_id = ?1",
            [id.to_string()],
            item_columns,
        )
        .optional()?
        .ok_or(ChatError::UnknownItem(id))?;
    parse_item(columns)
}
