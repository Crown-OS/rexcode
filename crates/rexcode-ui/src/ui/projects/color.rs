//! The colors a project's icon can wear.

use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Hue {
    Violet,
    Blue,
    Emerald,
    Sky,
    Amber,
    Rose,
    Lime,
    Teal,
    Orange,
    Indigo,
    Pink,
    Cyan,
}

impl Hue {
    /// The default palette. Its order decides the default colors, so entries
    /// must not be moved.
    pub const ALL: [Self; 12] = [
        Self::Violet,
        Self::Blue,
        Self::Emerald,
        Self::Sky,
        Self::Amber,
        Self::Rose,
        Self::Lime,
        Self::Teal,
        Self::Orange,
        Self::Indigo,
        Self::Pink,
        Self::Cyan,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Violet => "violet",
            Self::Blue => "blue",
            Self::Emerald => "emerald",
            Self::Sky => "sky",
            Self::Amber => "amber",
            Self::Rose => "rose",
            Self::Lime => "lime",
            Self::Teal => "teal",
            Self::Orange => "orange",
            Self::Indigo => "indigo",
            Self::Pink => "pink",
            Self::Cyan => "cyan",
        }
    }

    /// A light shade, legible under dark text in either color scheme.
    pub(in crate::ui) fn rgb(self) -> u32 {
        match self {
            Self::Violet => 0xc4b5fd,
            Self::Blue => 0x93c5fd,
            Self::Emerald => 0x6ee7b7,
            Self::Sky => 0x7dd3fc,
            Self::Amber => 0xfcd34d,
            Self::Rose => 0xfda4af,
            Self::Lime => 0xbef264,
            Self::Teal => 0x5eead4,
            Self::Orange => 0xfdba74,
            Self::Indigo => 0xa5b4fc,
            Self::Pink => 0xf9a8d4,
            Self::Cyan => 0x67e8f9,
        }
    }

    /// The default for the folder at `root`. It depends on the path alone, so
    /// it survives restarts and removing and adding the folder again.
    pub fn for_root(root: &Path) -> Self {
        // FNV-1a: unlike the standard hasher, the same in every build.
        let hash = root
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
            });
        Self::ALL[(hash % Self::ALL.len() as u64) as usize]
    }
}

/// Reads a saved color. One this version does not know means the default,
/// rather than a project list that cannot be loaded.
pub(super) fn lenient<'de, D: Deserializer<'de>>(source: D) -> Result<Option<Hue>, D::Error> {
    let saved = Option::<String>::deserialize(source)?;
    Ok(saved.and_then(|name| Hue::ALL.into_iter().find(|hue| hue.name() == name)))
}
