//! Delegated child chats, result hand-over and cancellation.

use anyhow::Result;
use rexcode_protocol::{CommandId, ConversationId};
use rusqlite::{Connection, OptionalExtension, params};

use crate::queue::push;
use crate::store::{insert_chat, load_chat};
use crate::{ChatError, ChatStore, new_id};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DelegationStatus {
    Open,
    Completed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delegation {
    pub parent: ConversationId,
    pub child: ConversationId,
    pub task: String,
    pub status: DelegationStatus,
    pub result: Option<String>,
}

impl ChatStore {
    /// Creates a child chat and queues its task. The parent does not wait
    /// inside a turn; the result arrives later as a queued message.
    pub fn delegate(&mut self, parent: ConversationId, task: &str) -> Result<ConversationId> {
        let child: ConversationId = new_id()?.to_string().parse()?;
        let message = new_id()?;
        let transaction = self.write()?;
        load_chat(&transaction, parent)?;
        if load(&transaction, parent)?.is_some_and(|own| own.status == DelegationStatus::Cancelled)
        {
            return Err(ChatError::DelegationClosed(parent).into());
        }
        let title: String = task
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(80)
            .collect();
        insert_chat(&transaction, child, &title, None)?;
        transaction.execute(
            "INSERT INTO delegations (child, parent, task, status) VALUES (?1, ?2, ?3, 'open')",
            params![child.to_string(), parent.to_string(), task],
        )?;
        push(&transaction, child, message, task)?;
        transaction.commit()?;
        Ok(child)
    }

    pub fn delegation(&self, child: ConversationId) -> Result<Delegation> {
        load(&self.connection, child)?.ok_or_else(|| ChatError::NotDelegated(child).into())
    }

    /// Direct children of a chat, in creation order.
    pub fn delegations(&self, parent: ConversationId) -> Result<Vec<Delegation>> {
        let mut statement = self
            .connection
            .prepare("SELECT child FROM delegations WHERE parent = ?1 ORDER BY rowid")?;
        let rows = statement.query_map([parent.to_string()], |row| row.get::<_, String>(0))?;
        rows.map(|row| self.delegation(row?.parse()?)).collect()
    }

    /// Records a child's result and queues it for the parent. Returns `false`
    /// if the same result was already recorded.
    pub fn complete(&mut self, child: ConversationId, result: &str) -> Result<bool> {
        let message = new_id()?;
        let transaction = self.write()?;
        let delegation = load(&transaction, child)?.ok_or(ChatError::NotDelegated(child))?;
        match delegation.status {
            DelegationStatus::Open => {}
            DelegationStatus::Completed if delegation.result.as_deref() == Some(result) => {
                return Ok(false);
            }
            _ => return Err(ChatError::DelegationClosed(child).into()),
        }
        hand_over(&transaction, &delegation, message, result)?;
        transaction.commit()?;
        Ok(true)
    }

    /// Cancels this chat's delegated task, if any, and every descendant's.
    ///
    /// Unsent messages of cancelled chats are dropped. Messages already sent
    /// are interrupted by the next flush.
    pub fn cancel(&mut self, chat: ConversationId) -> Result<Vec<ConversationId>> {
        let transaction = self.write()?;
        load_chat(&transaction, chat)?;
        let open = {
            let mut statement = transaction.prepare(
                "WITH RECURSIVE tree (id) AS (
                     VALUES (?1)
                     UNION
                     SELECT child FROM delegations JOIN tree ON parent = tree.id
                 )
                 SELECT child FROM delegations JOIN tree ON child = tree.id
                 WHERE status = 'open'",
            )?;
            let rows = statement.query_map([chat.to_string()], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for child in &open {
            transaction.execute(
                "UPDATE delegations SET status = 'cancelled' WHERE child = ?1",
                [child],
            )?;
            transaction.execute(
                "DELETE FROM queue WHERE chat = ?1 AND phase != 'sent'",
                [child],
            )?;
            // The interrupt ID is stored so that resending it is harmless.
            transaction.execute(
                "UPDATE queue SET interrupt_id = ?2 WHERE chat = ?1 AND interrupt_id IS NULL",
                params![child, new_id()?.to_string()],
            )?;
        }
        if !open.is_empty()
            && let Some(cancelled) = load(&transaction, chat)?
            && let Some(parent) = load(&transaction, cancelled.parent)?
            && let Some(reply) = parent.result
        {
            complete_if_idle(&transaction, parent.child, &reply)?;
        }
        transaction.commit()?;
        open.iter().map(|child| Ok(child.parse()?)).collect()
    }
}

/// Completes `child` with its reply once nothing else is outstanding for it.
pub(crate) fn complete_if_idle(
    connection: &Connection,
    child: ConversationId,
    reply: &str,
) -> Result<()> {
    let Some(delegation) = load(connection, child)? else {
        return Ok(());
    };
    let busy: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM queue WHERE chat = ?1)
             OR EXISTS (SELECT 1 FROM delegations WHERE parent = ?1 AND status = 'open')",
        [child.to_string()],
        |row| row.get(0),
    )?;
    if delegation.status == DelegationStatus::Open && !busy {
        hand_over(connection, &delegation, new_id()?, reply)?;
    } else if delegation.status == DelegationStatus::Open {
        connection.execute(
            "UPDATE delegations SET result=?2 WHERE child=?1",
            params![child.to_string(), reply],
        )?;
    }
    Ok(())
}

/// Must run in the transaction that observed the delegation as open.
fn hand_over(
    connection: &Connection,
    delegation: &Delegation,
    message: CommandId,
    result: &str,
) -> Result<()> {
    connection.execute(
        "UPDATE delegations SET status = 'completed', result = ?2 WHERE child = ?1",
        params![delegation.child.to_string(), result],
    )?;
    let text = format!("Delegated task {} finished:\n{result}", delegation.child);
    push(connection, delegation.parent, message, &text)
}

fn load(connection: &Connection, child: ConversationId) -> Result<Option<Delegation>> {
    let row = connection
        .query_row(
            "SELECT parent, task, status, result FROM delegations WHERE child = ?1",
            [child.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((parent, task, status, result)) = row else {
        return Ok(None);
    };
    let status = match status.as_str() {
        "open" => DelegationStatus::Open,
        "completed" => DelegationStatus::Completed,
        "cancelled" => DelegationStatus::Cancelled,
        other => anyhow::bail!("unknown delegation status {other}"),
    };
    Ok(Some(Delegation {
        parent: parent.parse()?,
        child,
        task,
        status,
        result,
    }))
}
