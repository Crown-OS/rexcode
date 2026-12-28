//! Command line parsing for the `rexcode-cli` binary.

use anyhow::{Context, bail, ensure};
use rexcode_protocol::{CommandId, ConversationId, Sequence};

pub const USAGE: &str = "usage:
  rexcode-cli create [--command-id ID] [--provider NAME [--model ID]] TITLE
  rexcode-cli send [--command-id ID] CONVERSATION TEXT
  rexcode-cli replay CONVERSATION [AFTER]

Reuse a command ID, with the same arguments, to retry safely.
Use -- before a title or text that starts with --.";

#[derive(Debug, PartialEq, Eq)]
pub enum Invocation {
    Create {
        command_id: Option<CommandId>,
        title: String,
        binding: Option<rexcode_protocol::ModelBinding>,
    },
    Send {
        command_id: Option<CommandId>,
        conversation: ConversationId,
        text: String,
    },
    Replay {
        conversation: ConversationId,
        after: Sequence,
    },
}

/// Parses the arguments that follow the program name.
pub fn parse(arguments: impl IntoIterator<Item = String>) -> anyhow::Result<Invocation> {
    let mut arguments = arguments.into_iter();
    let action = arguments.next().context(USAGE)?;
    let mut command_id = None;
    let mut provider = None;
    let mut model = None;
    let mut positionals = Vec::new();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--" => positionals.extend(arguments.by_ref()),
            "--provider" if action == "create" => {
                ensure!(provider.is_none(), "--provider given twice");
                let name = arguments.next().context("--provider needs a value")?;
                ensure!(
                    matches!(name.as_str(), "claude" | "codex" | "mock" | "acp"),
                    "unknown provider"
                );
                provider = Some(name);
            }
            "--model" if action == "create" => {
                ensure!(model.is_none(), "--model given twice");
                let name = arguments.next().context("--model needs a value")?;
                ensure!(
                    name.len() <= 128
                        && name
                            .as_bytes()
                            .first()
                            .is_some_and(u8::is_ascii_alphanumeric)
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b)),
                    "invalid model name"
                );
                model = Some(name);
            }
            "--command-id" => {
                ensure!(command_id.is_none(), "--command-id given twice");
                let value = arguments.next().context("--command-id needs a value")?;
                command_id = Some(value.parse().context("invalid command ID")?);
            }
            option if option.starts_with("--") => bail!("unknown option {option}\n{USAGE}"),
            _ => positionals.push(argument),
        }
    }

    let mut positionals = positionals.into_iter();
    let first = positionals.next();
    let second = positionals.next();
    ensure!(positionals.next().is_none(), "too many arguments\n{USAGE}");

    ensure!(
        model.is_none() || matches!(provider.as_deref(), Some("claude" | "codex")),
        "--model needs --provider claude or codex"
    );
    match (action.as_str(), first, second) {
        ("create", Some(title), None) => Ok(Invocation::Create {
            command_id,
            title,
            binding: provider.map(|provider| rexcode_protocol::ModelBinding { provider, model }),
        }),
        ("send", Some(conversation), Some(text)) => Ok(Invocation::Send {
            command_id,
            conversation: parse_conversation(&conversation)?,
            text,
        }),
        ("replay", Some(conversation), after) => {
            ensure!(command_id.is_none(), "replay does not take a command ID");
            let after = match after {
                Some(text) => Sequence(text.parse().context("invalid sequence")?),
                None => Sequence::START,
            };
            Ok(Invocation::Replay {
                conversation: parse_conversation(&conversation)?,
                after,
            })
        }
        _ => bail!(USAGE),
    }
}

fn parse_conversation(text: &str) -> anyhow::Result<ConversationId> {
    text.parse().context("invalid conversation ID")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0000000000000000000000000000002a";

    fn parse_words(words: &[&str]) -> anyhow::Result<Invocation> {
        parse(words.iter().map(|word| word.to_string()))
    }

    #[test]
    fn parses_retry_id() -> anyhow::Result<()> {
        let parsed = parse_words(&["send", "--command-id", ID, ID, "hi"])?;
        assert_eq!(
            parsed,
            Invocation::Send {
                command_id: Some(ID.parse()?),
                conversation: ID.parse()?,
                text: "hi".into(),
            }
        );
        Ok(())
    }

    #[test]
    fn replay_defaults_to_start() -> anyhow::Result<()> {
        let conversation = ID.parse()?;
        for (words, after) in [
            (vec!["replay", ID], Sequence::START),
            (vec!["replay", ID, "7"], Sequence(7)),
        ] {
            assert_eq!(
                parse_words(&words)?,
                Invocation::Replay {
                    conversation,
                    after
                }
            );
        }
        Ok(())
    }

    #[test]
    fn separator_allows_dashed_titles() -> anyhow::Result<()> {
        assert_eq!(
            parse_words(&["create", "--", "--title"])?,
            Invocation::Create {
                command_id: None,
                binding: None,
                title: "--title".into()
            }
        );
        Ok(())
    }

    #[test]
    fn provider_and_model_are_only_valid_at_creation() -> anyhow::Result<()> {
        let parsed = parse_words(&[
            "create",
            "--provider",
            "claude",
            "--model",
            "sonnet",
            "example",
        ])?;
        assert!(
            matches!(parsed, Invocation::Create{binding:Some(binding),..} if binding.provider=="claude" && binding.model.as_deref()==Some("sonnet"))
        );
        for args in [
            &["create", "--model", "id", "title"][..],
            &["create", "--provider", "mock", "--model", "id", "title"],
            &[
                "create",
                "--provider",
                "claude",
                "--model",
                "--help",
                "title",
            ],
            &["send", ID, "--provider", "codex", "text"],
        ] {
            assert!(parse_words(args).is_err());
        }
        Ok(())
    }

    #[test]
    fn rejects_bad_input() {
        for words in [
            vec![],
            vec!["create"],
            vec!["create", "a", "b"],
            vec!["send", ID],
            vec!["send", "nope", "hi"],
            vec!["replay", ID, "-1"],
            vec!["replay", "--command-id", ID, ID],
            vec!["create", "--command-id"],
            vec!["create", "--other"],
        ] {
            assert!(parse_words(&words).is_err(), "accepted {words:?}");
        }
    }
}
