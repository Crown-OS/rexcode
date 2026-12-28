//! The agent and model last picked for a new chat, kept for each project.

use std::collections::BTreeMap;

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

use crate::index::Index;

const EXTENSION: &str = "newchat";
const MAX_MODEL: usize = 128;

/// The providers the daemon can be started with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Claude,
    Codex,
    Acp,
    Mock,
}

impl Agent {
    pub const ALL: [Self; 4] = [Self::Claude, Self::Codex, Self::Acp, Self::Mock];

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Acp => "ACP",
            Self::Mock => "Mock",
        }
    }
}

/// An explicit provider constrains the daemon and never activates another adapter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub agent: Option<Agent>,
    /// Empty for no preference.
    pub model: String,
}

impl Choice {
    pub fn binding(&self) -> anyhow::Result<Option<rexcode_protocol::ModelBinding>> {
        let model = self.model.trim();
        if model.is_empty() && self.agent.is_none() {
            return Ok(None);
        }
        if !model.is_empty() {
            ensure!(
                matches!(self.agent, Some(Agent::Claude | Agent::Codex)),
                "Choose Claude or Codex to set a model."
            );
            ensure!(
                model.len() <= MAX_MODEL
                    && model.as_bytes()[0].is_ascii_alphanumeric()
                    && model
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b)),
                "Enter a model ID up to 128 characters with no spaces."
            );
        }
        Ok(self.agent.map(|agent| rexcode_protocol::ModelBinding {
            provider: agent.name().to_ascii_lowercase(),
            model: (!model.is_empty()).then(|| model.to_owned()),
        }))
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    projects: BTreeMap<u64, Choice>,
    /// For chats made while no listed project is open.
    unfiled: Choice,
}

pub(crate) fn load(index: &Index, project: Option<u64>) -> anyhow::Result<Choice> {
    let mut saved: Saved = index
        .load_sidecar(EXTENSION)
        .context("cannot load the new chat preferences")?;
    Ok(match project {
        Some(id) => saved.projects.remove(&id).unwrap_or_default(),
        None => saved.unfiled,
    })
}

/// Keeps other projects' choices. A damaged file is not replaced.
pub(crate) fn save(index: &Index, project: Option<u64>, mut choice: Choice) -> anyhow::Result<()> {
    choice.binding()?;
    choice.model = choice.model.trim().to_owned();
    index
        .update_sidecar::<Saved>(EXTENSION, |saved| match project {
            Some(id) => {
                saved.projects.insert(id, choice);
            }
            None => saved.unfiled = choice,
        })
        .context("cannot save the new chat preferences")
}

/// Read the local choices without exposing the associated project IDs.
pub(crate) fn models(index: &Index) -> anyhow::Result<impl Iterator<Item = Choice> + use<>> {
    let saved: Saved = index.load_sidecar(EXTENSION)?;
    Ok(saved
        .projects
        .into_values()
        .chain(std::iter::once(saved.unfiled)))
}
