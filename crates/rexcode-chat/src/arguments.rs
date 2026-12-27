//! Command handling for the `rexcode-chat` binary.

use std::io::Write;

use anyhow::{Context, Result, bail};
use rexcode_protocol::{CommandId, ConversationId};

use crate::{ChatStore, Transport, new_id};

pub const USAGE: &str = "usage:
  rexcode-chat new TITLE
  rexcode-chat list [--all]
  rexcode-chat pin|unpin|archive|restore CHAT
  rexcode-chat draft CHAT
  rexcode-chat save-draft CHAT REVISION TEXT
  rexcode-chat send-draft CHAT REVISION
  rexcode-chat enqueue CHAT TEXT
  rexcode-chat queue CHAT
  rexcode-chat edit ITEM REVISION TEXT
  rexcode-chat remove|next|retry ITEM REVISION
  rexcode-chat flush [CHAT]
  rexcode-chat sync CHAT
  rexcode-chat history CHAT
  rexcode-chat search [--all] QUERY
  rexcode-chat fork [--turn ID] CHAT TITLE
  rexcode-chat delegate CHAT TASK
  rexcode-chat tasks CHAT
  rexcode-chat complete CHILD RESULT
  rexcode-chat cancel CHAT

Use -- before text that starts with --.";

pub fn run(
    arguments: impl IntoIterator<Item = String>,
    store: &mut ChatStore,
    transport: &dyn Transport,
    out: &mut dyn Write,
) -> Result<()> {
    let mut arguments = arguments.into_iter();
    let action = arguments.next().context(USAGE)?;
    let mut all = false;
    let mut turn = None;
    let mut words = Vec::new();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--" => words.extend(arguments.by_ref()),
            "--all" if matches!(action.as_str(), "list" | "search") => all = true,
            "--turn" if action == "fork" => {
                let value = arguments.next().context("--turn needs a value")?;
                turn = Some(value.parse::<CommandId>().context("invalid turn ID")?);
            }
            option if option.starts_with("--") => bail!("unknown option {option}\n{USAGE}"),
            _ => words.push(argument),
        }
    }
    let words: Vec<&str> = words.iter().map(String::as_str).collect();

    match (action.as_str(), words.as_slice()) {
        ("new", [title]) => {
            let id: ConversationId = new_id()?.to_string().parse()?;
            store.create(id, title)?;
            writeln!(out, "{id}")?;
        }
        ("list", []) => {
            for chat in store.list(all)? {
                let flags = format!(
                    "{}{}",
                    if chat.pinned { "p" } else { "-" },
                    if chat.archived { "a" } else { "-" }
                );
                writeln!(out, "{}\t{flags}\t{:?}", chat.id, chat.title)?;
            }
        }
        ("pin", [id]) => store.set_pinned(chat(id)?, true)?,
        ("unpin", [id]) => store.set_pinned(chat(id)?, false)?,
        ("archive", [id]) => store.set_archived(chat(id)?, true)?,
        ("restore", [id]) => store.set_archived(chat(id)?, false)?,
        ("draft", [id]) => {
            let draft = store.draft(chat(id)?)?;
            writeln!(out, "{}\t{:?}", draft.revision, draft.text)?;
        }
        ("save-draft", [id, revision, text]) => {
            let next = store.save_draft(chat(id)?, number(revision)?, text)?;
            writeln!(out, "{next}")?;
        }
        ("send-draft", [id, revision]) => {
            let item = store.send_draft(chat(id)?, number(revision)?)?;
            writeln!(out, "{item}")?;
        }
        ("enqueue", [id, text]) => {
            let item = store.enqueue(chat(id)?, text)?;
            writeln!(out, "{item}")?;
        }
        ("queue", [id]) => {
            for item in store.queue(chat(id)?)? {
                writeln!(
                    out,
                    "{}\t{}\t{:?}\t{:?}",
                    item.command_id, item.revision, item.phase, item.text
                )?;
            }
        }
        ("edit", [id, revision, text]) => {
            let next = store.edit(item(id)?, number(revision)?, text)?;
            writeln!(out, "{next}")?;
        }
        ("remove", [id, revision]) => {
            let removed = store.remove(item(id)?, number(revision)?)?;
            writeln!(out, "removed\t{:?}", removed.phase)?;
        }
        ("next", [id, revision]) => store.send_next(item(id)?, number(revision)?)?,
        ("retry", [id, revision]) => {
            let next = store.retry(item(id)?, number(revision)?)?;
            writeln!(out, "{next}")?;
        }
        ("flush", rest @ ([] | [_])) => {
            let chats = match rest {
                [id] => vec![chat(id)?],
                _ => store.list(true)?.iter().map(|chat| chat.id).collect(),
            };
            for id in chats {
                if store.queue(id)?.is_empty() {
                    continue;
                }
                let report = store.flush(id, transport)?;
                writeln!(
                    out,
                    "{id}\tfinished={}\twaiting={}\tblocked={:?}",
                    report.finished, report.waiting, report.blocked
                )?;
            }
        }
        ("sync", [id]) => {
            let id = chat(id)?;
            store.sync(&transport.state(id)?)?;
        }
        ("history", [id]) => {
            for message in store.history(chat(id)?)? {
                let role = if message.assistant {
                    "assistant"
                } else {
                    "user"
                };
                writeln!(out, "{}\t{role}\t{:?}", message.message_id, message.text)?;
            }
        }
        ("search", [query]) => {
            for hit in store.search(query, all)? {
                let message = hit.message_id.as_deref().unwrap_or("title");
                writeln!(out, "{}\t{message}\t{:?}", hit.chat, hit.text)?;
            }
        }
        ("fork", [source, title]) => {
            let source = chat(source)?;
            store.chat(source)?;
            let state = transport.state(source)?;
            let target: ConversationId = new_id()?.to_string().parse()?;
            store.fork(&state, turn, target, title)?;
            writeln!(out, "{target}")?;
        }
        ("delegate", [parent, task]) => {
            let child = store.delegate(chat(parent)?, task)?;
            writeln!(out, "{child}")?;
        }
        ("tasks", [parent]) => {
            for task in store.delegations(chat(parent)?)? {
                writeln!(out, "{}\t{:?}\t{:?}", task.child, task.status, task.task)?;
            }
        }
        ("complete", [child, result]) => {
            store.complete(chat(child)?, result)?;
        }
        ("cancel", [id]) => {
            for child in store.cancel(chat(id)?)? {
                writeln!(out, "cancelled\t{child}")?;
            }
        }
        _ => bail!(USAGE),
    }
    Ok(())
}

fn chat(text: &str) -> Result<ConversationId> {
    text.parse().context("invalid chat ID")
}

fn item(text: &str) -> Result<CommandId> {
    text.parse().context("invalid item ID")
}

fn number(text: &str) -> Result<u64> {
    text.parse().context("invalid revision")
}
