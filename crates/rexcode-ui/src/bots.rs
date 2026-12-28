//! Local bot profiles and the chats that belong to them, kept in a private file
//! beside the chat list. The daemon knows nothing about bots.
//!
//! A file that cannot be parsed, or that breaks any limit, is reported and never
//! overwritten.

use std::collections::BTreeSet;

use anyhow::{Context, ensure};
use rexcode_protocol::ConversationId;
use serde::{Deserialize, Serialize};

use crate::index::Index;
use crate::new_chat::Choice;

const MAX_PROFILE_BYTES: u64 = 8 * 1024 * 1024;
const EXTENSION: &str = "bots";
pub const MAX_BOTS: usize = 64;
/// In characters.
pub const MAX_NAME: usize = 64;
/// The most bytes in each of the soul and the memory.
pub const MAX_GUIDANCE: usize = 8 * 1024;
/// The most chats a bot keeps besides its home.
pub const MAX_CHATS: usize = 256;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bot {
    /// Zero for a bot that has not been saved.
    pub id: u64,
    pub name: String,
    pub soul: String,
    pub memory: String,
    /// The agent and model of chats made from now on. Existing chats keep theirs.
    pub choice: Choice,
    pub home: Option<ConversationId>,
    pub chats: Vec<ConversationId>,
    /// A paused bot gets no new chats.
    pub paused: bool,
}

impl Bot {
    /// The text put in the draft of a new chat for the user to review and send.
    /// `None` if there is nothing to say.
    pub fn guidance(&self) -> Option<String> {
        let sections = [("SOUL", &self.soul), ("MEMORY", &self.memory)]
            .into_iter()
            .filter(|(_, text)| !text.trim().is_empty())
            .map(|(heading, text)| format!("{heading}:\n{}", text.trim()))
            .collect::<Vec<_>>();
        (!sections.is_empty()).then(|| sections.join("\n\n"))
    }

    fn normalize(&mut self) {
        self.name = self.name.trim().to_owned();
        self.choice.model = self.choice.model.trim().to_owned();
        for text in [&mut self.soul, &mut self.memory] {
            if text.contains('\r') {
                *text = text.replace("\r\n", "\n").replace('\r', "\n");
            }
        }
    }

    fn check(&self) -> anyhow::Result<()> {
        ensure!(
            !self.name.is_empty() && self.name == self.name.trim(),
            "A bot needs a name."
        );
        ensure!(
            self.name.chars().count() <= MAX_NAME && !self.name.chars().any(char::is_control),
            "A bot name is one line of up to {MAX_NAME} characters."
        );
        for (label, text) in [("SOUL", &self.soul), ("MEMORY", &self.memory)] {
            ensure!(
                text.len() <= MAX_GUIDANCE,
                "{label} is limited to {MAX_GUIDANCE} bytes."
            );
            ensure!(
                !text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\t')),
                "{label} contains control characters."
            );
        }
        self.choice.binding()?;
        ensure!(
            self.chats.len() <= MAX_CHATS,
            "A bot keeps up to {MAX_CHATS} chats."
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(try_from = "Unchecked")]
pub(crate) struct Profiles {
    /// The highest ID ever given out, so that a deleted one is not reused.
    last_id: u64,
    pub(crate) bots: Vec<Bot>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Unchecked {
    last_id: u64,
    bots: Vec<Bot>,
}

impl TryFrom<Unchecked> for Profiles {
    type Error = String;

    fn try_from(Unchecked { last_id, bots }: Unchecked) -> Result<Self, String> {
        let profiles = Self { last_id, bots };
        profiles.check().map_err(|error| format!("{error:#}"))?;
        Ok(profiles)
    }
}

impl Profiles {
    fn check(&self) -> anyhow::Result<()> {
        ensure!(self.bots.len() <= MAX_BOTS, "too many bots");
        let (mut ids, mut names, mut chats) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        for bot in &self.bots {
            bot.check()?;
            ensure!(
                bot.id != 0 && bot.id <= self.last_id && ids.insert(bot.id),
                "invalid bot ID"
            );
            ensure!(names.insert(bot.name.to_lowercase()), "repeated bot name");
            ensure!(
                bot.home.iter().chain(&bot.chats).all(|c| chats.insert(*c)),
                "a chat belongs to more than one place"
            );
        }
        Ok(())
    }

    pub(crate) fn get(&self, id: u64) -> anyhow::Result<&Bot> {
        self.bots
            .iter()
            .find(|bot| bot.id == id)
            .context("That bot no longer exists.")
    }

    fn get_mut(&mut self, id: u64) -> anyhow::Result<&mut Bot> {
        self.bots
            .iter_mut()
            .find(|bot| bot.id == id)
            .context("That bot no longer exists.")
    }

    /// Inserts a bot with ID zero, or changes the profile of a saved one. Which
    /// chats belong to it is never taken from the caller.
    pub(crate) fn put(&mut self, mut bot: Bot) -> anyhow::Result<u64> {
        bot.normalize();
        let name = bot.name.to_lowercase();
        ensure!(
            self.bots
                .iter()
                .all(|other| other.id == bot.id || other.name.to_lowercase() != name),
            "Another bot is already named {}.",
            bot.name
        );
        if bot.id == 0 {
            ensure!(
                self.bots.len() < MAX_BOTS,
                "You can keep up to {MAX_BOTS} bots."
            );
            (bot.home, bot.chats) = (None, Vec::new());
            bot.check()?;
            self.last_id = self.last_id.checked_add(1).context("out of bot IDs")?;
            bot.id = self.last_id;
            let id = bot.id;
            self.bots.push(bot);
            Ok(id)
        } else {
            let saved = self.get_mut(bot.id)?;
            bot.home = saved.home;
            bot.chats.clone_from(&saved.chats);
            bot.check()?;
            let id = bot.id;
            *saved = bot;
            Ok(id)
        }
    }

    pub(crate) fn remove(&mut self, id: u64) -> anyhow::Result<()> {
        self.get(id)?;
        self.bots.retain(|bot| bot.id != id);
        Ok(())
    }

    /// Gives `chat` to a bot, as its home or as another chat. If a home is asked
    /// for and there already is one, it is returned and nothing changes.
    pub(crate) fn link(
        &mut self,
        id: u64,
        chat: ConversationId,
        home: bool,
    ) -> anyhow::Result<Option<ConversationId>> {
        let bot = self.get_mut(id)?;
        if home && bot.home.is_some() {
            return Ok(bot.home);
        }
        ensure!(
            !bot.paused,
            "{} is paused. Resume it to start a chat.",
            bot.name
        );
        if home {
            bot.home = Some(chat);
        } else {
            ensure!(
                bot.chats.len() < MAX_CHATS,
                "A bot keeps up to {MAX_CHATS} chats."
            );
            bot.chats.push(chat);
        }
        Ok(None)
    }

    /// Drops a chat that turned out never to have been made.
    pub(crate) fn forget(&mut self, chat: ConversationId) {
        for bot in &mut self.bots {
            let _ = bot.home.take_if(|home| *home == chat);
            bot.chats.retain(|other| *other != chat);
        }
    }
}

pub(crate) fn load(index: &Index) -> anyhow::Result<Profiles> {
    index
        .read_bounded(EXTENSION, MAX_PROFILE_BYTES)
        .context("cannot load the bots")
}

/// Applies `edit` to what is on disk now, keeping changes by other windows.
/// Nothing changes if it fails.
pub(crate) fn change<T>(
    index: &Index,
    edit: impl FnOnce(&mut Profiles) -> anyhow::Result<T>,
) -> anyhow::Result<(Profiles, T)> {
    index
        .edit_private(EXTENSION, MAX_PROFILE_BYTES, edit)
        .context("cannot save the bots")
}
