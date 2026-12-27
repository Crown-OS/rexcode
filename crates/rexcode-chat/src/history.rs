//! Message index, search and forks.

use anyhow::Result;
use rexcode_protocol::{Command, CommandId, ConversationId, ConversationState, Message, Outcome};
use rusqlite::{Connection, params};

use crate::store::{insert_chat, load_chat};
use crate::{ChatError, ChatStore, Origin};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryMessage {
    pub message_id: String,
    pub assistant: bool,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub chat: ConversationId,
    /// `None` when the title matched.
    pub message_id: Option<String>,
    pub text: String,
}

impl ChatStore {
    /// Indexes the messages of a conversation's current state.
    pub fn sync(&mut self, state: &ConversationState) -> Result<()> {
        let transaction = self.write()?;
        load_chat(&transaction, state.conversation())?;
        index(&transaction, state.conversation(), state.messages(), false)?;
        transaction.commit()?;
        Ok(())
    }

    /// Indexed messages in order, including history copied by a fork.
    pub fn history(&self, chat: ConversationId) -> Result<Vec<HistoryMessage>> {
        let mut statement = self.connection.prepare(
            "SELECT message_id, assistant, text FROM history
             WHERE chat = ?1 ORDER BY position",
        )?;
        let rows = statement.query_map([chat.to_string()], |row| {
            Ok(HistoryMessage {
                message_id: row.get(0)?,
                assistant: row.get(1)?,
                text: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Case-insensitive substring search over titles and indexed messages.
    pub fn search(&self, query: &str, include_archived: bool) -> Result<Vec<SearchHit>> {
        let needle = query.to_lowercase();
        if needle.trim().is_empty() {
            return Ok(Vec::new());
        }
        let mut hits = Vec::new();
        for chat in self.list(include_archived)? {
            if chat.title.to_lowercase().contains(&needle) {
                hits.push(SearchHit {
                    chat: chat.id,
                    message_id: None,
                    text: chat.title,
                });
            }
            for message in self.history(chat.id)? {
                if message.text.to_lowercase().contains(&needle) {
                    hits.push(SearchHit {
                        chat: chat.id,
                        message_id: Some(message.message_id),
                        text: message.text,
                    });
                }
            }
        }
        Ok(hits)
    }

    /// Creates `target` with the source history through a completed turn: the
    /// given one, or the latest. A turn is complete when its command succeeded.
    ///
    /// Only messages are copied, so nothing in the fork is live. The source is
    /// not changed.
    pub fn fork(
        &mut self,
        source: &ConversationState,
        turn: Option<CommandId>,
        target: ConversationId,
        title: &str,
    ) -> Result<Origin> {
        let (turn, end) = completed_turn(source, turn)?;
        let origin = Origin {
            chat: source.conversation(),
            turn,
        };
        let transaction = self.write()?;
        insert_chat(&transaction, target, title, Some(origin))?;
        // A source that is itself a fork has history its journal does not hold.
        transaction.execute(
            "INSERT INTO history (chat, message_id, position, assistant, text, inherited)
             SELECT ?2, message_id, position, assistant, text, 1 FROM history
             WHERE chat = ?1 AND inherited = 1",
            params![origin.chat.to_string(), target.to_string()],
        )?;
        index(&transaction, target, &source.messages()[..end], true)?;
        transaction.commit()?;
        Ok(origin)
    }
}

/// The chosen turn and the number of messages up to its end.
fn completed_turn(
    state: &ConversationState,
    wanted: Option<CommandId>,
) -> Result<(CommandId, usize)> {
    let messages = state.messages();
    let succeeded = |id: CommandId| {
        state
            .command(id)
            .is_some_and(|record| record.outcome == Some(Outcome::Succeeded))
    };
    for (index, message) in messages.iter().enumerate().rev() {
        let Some(turn) = message.reply_to else {
            continue;
        };
        if wanted.is_some_and(|wanted| wanted != turn) || !succeeded(turn) {
            continue;
        }
        let is_send = state.command(turn).is_some_and(|record| {
            matches!(
                record.command,
                Command::SendMessage { .. } | Command::ContinueFork { .. }
            )
        });
        if is_send {
            return Ok((turn, index + 1));
        }
    }
    Err(ChatError::NoCompletedTurn.into())
}

fn index(
    connection: &Connection,
    chat: ConversationId,
    messages: &[Message],
    inherited: bool,
) -> Result<()> {
    let mut statement = connection.prepare_cached(
        "INSERT INTO history (chat, message_id, position, assistant, text, inherited)
         VALUES (?1, ?2,
                 (SELECT COALESCE(MAX(position), 0) + 1 FROM history WHERE chat = ?1),
                 ?3, ?4, ?5)
         ON CONFLICT (chat, message_id) DO UPDATE SET text = excluded.text WHERE text <> excluded.text",
    )?;
    let chat = chat.to_string();
    for message in messages {
        statement.execute(params![
            chat,
            message.id.to_string(),
            message.reply_to.is_some(),
            message.text,
            inherited,
        ])?;
    }
    Ok(())
}
