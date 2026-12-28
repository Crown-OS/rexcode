//! Builders for daemon requests.
//!
//! The conversation or message created by a command takes its numeric ID from
//! the command ID, so that ID alone is enough to rebuild an identical retry.

use std::num::NonZeroU128;

use anyhow::{Context, anyhow};
use rexcode_protocol::{
    Command, CommandEnvelope, CommandId, ConversationId, MessageId, PROTOCOL_VERSION, Request,
    Sequence,
};

/// Allocates a random command ID.
pub fn new_command_id() -> anyhow::Result<CommandId> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| anyhow!("cannot generate an ID: {error}"))?;
    let value = NonZeroU128::new(u128::from_ne_bytes(bytes)).context("generated a zero ID")?;
    Ok(CommandId::new(value))
}

/// The conversation that [`create_conversation`] makes for `command`.
pub fn created_conversation(command: CommandId) -> anyhow::Result<ConversationId> {
    Ok(command.to_string().parse()?)
}

pub fn create_conversation(command: CommandId, title: String) -> anyhow::Result<Request> {
    let conversation = created_conversation(command)?;
    Ok(submit(
        command,
        conversation,
        Command::CreateConversation { title },
    ))
}

/// Require the host to use the named provider for the life of the chat.
pub fn create_bound_conversation(
    command: CommandId,
    title: String,
    binding: rexcode_protocol::ModelBinding,
) -> anyhow::Result<Request> {
    Ok(submit(
        command,
        created_conversation(command)?,
        Command::CreateBoundConversation { title, binding },
    ))
}

pub fn send_message(
    command: CommandId,
    conversation: ConversationId,
    text: String,
) -> anyhow::Result<Request> {
    let message_id: MessageId = command.to_string().parse()?;
    Ok(submit(
        command,
        conversation,
        Command::SendMessage { message_id, text },
    ))
}

pub fn replay(conversation: ConversationId, after: Sequence) -> Request {
    Request::Subscribe {
        version: PROTOCOL_VERSION,
        conversation,
        after,
    }
}

fn submit(id: CommandId, conversation: ConversationId, command: Command) -> Request {
    Request::Submit(CommandEnvelope {
        version: PROTOCOL_VERSION,
        id,
        conversation,
        command,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_rebuild_the_same_request() -> anyhow::Result<()> {
        let command = new_command_id()?;
        let conversation = created_conversation(command)?;
        assert_eq!(
            create_conversation(command, "a".into())?,
            create_conversation(command, "a".into())?
        );
        assert_eq!(
            send_message(command, conversation, "b".into())?,
            send_message(command, conversation, "b".into())?
        );
        Ok(())
    }

    #[test]
    fn command_ids_differ() -> anyhow::Result<()> {
        assert_ne!(new_command_id()?, new_command_id()?);
        Ok(())
    }
}
