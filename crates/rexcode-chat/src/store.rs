//! Opening the store, chat lifecycle and drafts.

use std::path::Path;

use anyhow::{Context, Result};
use rexcode_cli::request;
use rexcode_protocol::{CommandId, ConversationId};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::{ChatError, Conflict, schema};

/// A fresh random ID. Parse its text form to use it as another ID type.
pub fn new_id() -> Result<CommandId> {
    request::new_command_id()
}

/// Provenance of a forked chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin {
    pub chat: ConversationId,
    pub turn: CommandId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chat {
    pub id: ConversationId,
    pub title: String,
    pub pinned: bool,
    pub archived: bool,
    pub forked_from: Option<Origin>,
}

/// Revision 0 means no draft was ever saved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub revision: u64,
    pub text: String,
}

pub struct ChatStore {
    pub(crate) connection: Connection,
}

impl ChatStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let mut connection = Connection::open(path)
            .with_context(|| format!("cannot open chat store {}", path.display()))?;
        schema::prepare(&mut connection)?;
        Ok(Self { connection })
    }

    pub(crate) fn write(&mut self) -> Result<Transaction<'_>> {
        Ok(self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }

    /// Creates a chat locally. The daemon conversation is created on flush.
    pub fn create(&mut self, id: ConversationId, title: &str) -> Result<()> {
        let transaction = self.write()?;
        insert_chat(&transaction, id, title, None)?;
        transaction.commit()?;
        Ok(())
    }

    pub fn chat(&self, id: ConversationId) -> Result<Chat> {
        load_chat(&self.connection, id)
    }

    /// Pinned chats first, then in creation order.
    pub fn list(&self, include_archived: bool) -> Result<Vec<Chat>> {
        let mut statement = self.connection.prepare(
            "SELECT id, title, pinned, archived, forked_from, forked_turn FROM chats
             WHERE archived = 0 OR ?1
             ORDER BY pinned DESC, rowid",
        )?;
        let rows = statement.query_map([include_archived], chat_columns)?;
        rows.map(|row| parse_chat(row?)).collect()
    }

    pub fn set_pinned(&mut self, id: ConversationId, pinned: bool) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE chats SET pinned = ?2 WHERE id = ?1",
            params![id.to_string(), pinned],
        )?;
        found(changed, id)
    }

    pub fn set_archived(&mut self, id: ConversationId, archived: bool) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE chats SET archived = ?2 WHERE id = ?1",
            params![id.to_string(), archived],
        )?;
        found(changed, id)
    }

    pub fn draft(&self, chat: ConversationId) -> Result<Draft> {
        load_chat(&self.connection, chat)?;
        load_draft(&self.connection, chat)
    }

    /// Saves a draft based on revision `expected`. Empty text clears it while
    /// keeping the revision, so an older editor cannot restore stale text.
    pub fn save_draft(&mut self, chat: ConversationId, expected: u64, text: &str) -> Result<u64> {
        let transaction = self.write()?;
        load_chat(&transaction, chat)?;
        let current = load_draft(&transaction, chat)?.revision;
        check_revision(expected, current)?;
        let revision = current + 1;
        transaction.execute(
            "INSERT INTO drafts (chat, revision, text) VALUES (?1, ?2, ?3)
             ON CONFLICT (chat) DO UPDATE SET revision = excluded.revision, text = excluded.text",
            params![chat.to_string(), column(revision)?, text],
        )?;
        transaction.commit()?;
        Ok(revision)
    }
}

pub(crate) fn check_revision(expected: u64, current: u64) -> Result<()> {
    if expected == current {
        Ok(())
    } else {
        Err(ChatError::Conflict(Conflict { expected, current }).into())
    }
}

pub(crate) fn column(value: u64) -> Result<i64> {
    i64::try_from(value).context("revision exceeds the storable range")
}

fn found(changed: usize, id: ConversationId) -> Result<()> {
    if changed == 0 {
        Err(ChatError::UnknownChat(id).into())
    } else {
        Ok(())
    }
}

pub(crate) fn insert_chat(
    connection: &Connection,
    id: ConversationId,
    title: &str,
    origin: Option<Origin>,
) -> Result<()> {
    if title.trim().is_empty() {
        return Err(ChatError::Empty.into());
    }
    let inserted = connection.execute(
        "INSERT OR IGNORE INTO chats (id, title, forked_from, forked_turn)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            id.to_string(),
            title,
            origin.map(|origin| origin.chat.to_string()),
            origin.map(|origin| origin.turn.to_string()),
        ],
    )?;
    if inserted == 0 {
        return Err(ChatError::ChatExists(id).into());
    }
    Ok(())
}

type ChatColumns = (String, String, bool, bool, Option<String>, Option<String>);

fn chat_columns(row: &Row<'_>) -> rusqlite::Result<ChatColumns> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn parse_chat((id, title, pinned, archived, from, turn): ChatColumns) -> Result<Chat> {
    let forked_from = match (from, turn) {
        (Some(chat), Some(turn)) => Some(Origin {
            chat: chat.parse()?,
            turn: turn.parse()?,
        }),
        _ => None,
    };
    Ok(Chat {
        id: id.parse()?,
        title,
        pinned,
        archived,
        forked_from,
    })
}

pub(crate) fn load_chat(connection: &Connection, id: ConversationId) -> Result<Chat> {
    let columns = connection
        .query_row(
            "SELECT id, title, pinned, archived, forked_from, forked_turn
             FROM chats WHERE id = ?1",
            [id.to_string()],
            chat_columns,
        )
        .optional()?
        .ok_or(ChatError::UnknownChat(id))?;
    parse_chat(columns)
}

pub(crate) fn load_draft(connection: &Connection, chat: ConversationId) -> Result<Draft> {
    let row: Option<(i64, String)> = connection
        .query_row(
            "SELECT revision, text FROM drafts WHERE chat = ?1",
            [chat.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        Some((revision, text)) => Draft {
            revision: u64::try_from(revision)?,
            text,
        },
        None => Draft::default(),
    })
}
