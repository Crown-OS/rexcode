//! The `rexcode-network` command line.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, bail, ensure};
use rexcode_cli::arguments::{self, Invocation};
use rexcode_cli::{Client, paths, request};
use rexcode_protocol::{CommandId, ConversationId, Request, Response};

use crate::{GrantStore, Host, HostConfig, Identity, RemoteClient, load_certificate};

pub const USAGE: &str = "usage:
  rexcode-network serve --listen IP:PORT --cert FILE --key FILE
  rexcode-network grant --peer NAME --cert FILE --project PROJECT
  rexcode-network revoke --peer NAME --project PROJECT
  rexcode-network assign --conversation ID --project PROJECT
  rexcode-network unassign --conversation ID
  rexcode-network remote --connect IP:PORT --server-cert FILE [--server-name NAME]
      --cert FILE --key FILE --project PROJECT -- create|send|replay ...

Host commands also accept --grants FILE.";

/// `--name value` pairs up to an optional `--`.
struct Options(BTreeMap<String, String>);

impl Options {
    fn parse(arguments: &mut impl Iterator<Item = String>) -> anyhow::Result<Self> {
        let mut options = BTreeMap::new();
        while let Some(argument) = arguments.next() {
            if argument == "--" {
                break;
            }
            let name = argument.strip_prefix("--").context(USAGE)?;
            let value = arguments.next().context(USAGE)?;
            ensure!(
                options.insert(name.to_string(), value).is_none(),
                "--{name} given twice"
            );
        }
        Ok(Self(options))
    }

    fn take(&mut self, name: &str) -> anyhow::Result<String> {
        self.0
            .remove(name)
            .with_context(|| format!("--{name} is required\n{USAGE}"))
    }

    fn finish(&self) -> anyhow::Result<()> {
        if let Some(name) = self.0.keys().next() {
            bail!("unknown option --{name}\n{USAGE}");
        }
        Ok(())
    }

    fn grants(&mut self) -> anyhow::Result<GrantStore> {
        Ok(GrantStore::new(match self.0.remove("grants") {
            Some(path) => PathBuf::from(path),
            None => paths::state_dir(&paths::process_environment)?.join("network-grants.json"),
        }))
    }
}

/// Runs the arguments that follow the program name.
pub fn run(arguments: impl IntoIterator<Item = String>) -> anyhow::Result<()> {
    let mut arguments = arguments.into_iter();
    let action = arguments.next().context(USAGE)?;
    let mut options = Options::parse(&mut arguments)?;
    if action == "remote" {
        return remote(options, arguments);
    }
    ensure!(arguments.next().is_none(), USAGE);
    let grants = options.grants()?;
    match action.as_str() {
        "serve" => {
            let listen: SocketAddr = options
                .take("listen")?
                .parse()
                .context("--listen needs IP:PORT")?;
            let identity = Identity::load(
                options.take("cert")?.as_ref(),
                options.take("key")?.as_ref(),
            )?;
            options.finish()?;
            let host = Host::start(HostConfig {
                listen,
                identity,
                grants,
                local: Client::from_environment()?,
            })?;
            eprintln!("rexcode-network: listening on {}", host.address());
            host.wait()
        }
        "grant" => {
            let peer = options.take("peer")?;
            let certificate = options.take("cert")?;
            let project = options.take("project")?;
            options.finish()?;
            grants.grant(&peer, certificate.as_ref(), &project)
        }
        "revoke" => {
            let peer = options.take("peer")?;
            let project = options.take("project")?;
            options.finish()?;
            grants.revoke(&peer, &project)
        }
        "assign" => {
            let conversation: ConversationId = options.take("conversation")?.parse()?;
            let project = options.take("project")?;
            options.finish()?;
            grants.assign(conversation, &project)
        }
        "unassign" => {
            let conversation: ConversationId = options.take("conversation")?.parse()?;
            options.finish()?;
            grants.unassign(conversation)
        }
        _ => bail!(USAGE),
    }
}

fn remote(mut options: Options, arguments: impl Iterator<Item = String>) -> anyhow::Result<()> {
    let address: SocketAddr = options
        .take("connect")?
        .parse()
        .context("--connect needs IP:PORT")?;
    let server = load_certificate(options.take("server-cert")?.as_ref())?;
    let server_name = options.0.remove("server-name");
    let identity = Identity::load(
        options.take("cert")?.as_ref(),
        options.take("key")?.as_ref(),
    )?;
    let project = options.take("project")?;
    options.finish()?;
    let request = build(arguments::parse(arguments)?)?;
    let client = RemoteClient::new(address, server_name, &identity, server)?;
    let response = client.connect(&project)?.send(&request)?;
    if let Response::Error(message) = &response {
        bail!("{message}");
    }
    println!("{}", serde_json::to_string(&response)?);
    Ok(())
}

/// Reports a generated command ID before sending, so it can be reused.
fn build(invocation: Invocation) -> anyhow::Result<Request> {
    let identify = |given: Option<CommandId>| -> anyhow::Result<CommandId> {
        let id = match given {
            Some(id) => id,
            None => request::new_command_id()?,
        };
        eprintln!("command ID: {id}");
        Ok(id)
    };
    match invocation {
        Invocation::Create {
            binding: Some(_), ..
        } => bail!("provider and model selection is only supported for local chats"),
        Invocation::Create {
            command_id,
            title,
            binding: None,
        } => request::create_conversation(identify(command_id)?, title),
        Invocation::Send {
            command_id,
            conversation,
            text,
        } => request::send_message(identify(command_id)?, conversation, text),
        Invocation::Replay {
            conversation,
            after,
        } => Ok(request::replay(conversation, after)),
    }
}

#[test]
fn remote_create_never_discards_a_requested_binding() -> anyhow::Result<()> {
    for args in [
        vec!["create", "--provider", "claude", "title"],
        vec![
            "create",
            "--provider",
            "codex",
            "--model",
            "example",
            "title",
        ],
    ] {
        let parsed = arguments::parse(args.into_iter().map(String::from))?;
        assert!(build(parsed).is_err_and(|err| err.to_string().contains("local chats")));
    }
    assert!(build(arguments::parse(["create", "title"].map(String::from))?).is_ok());
    Ok(())
}
