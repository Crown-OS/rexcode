//! Appearance preferences and the file that keeps them between launches.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use rexcode_cli::paths;
use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "ui-appearance.json";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    /// Follows the desktop.
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextWeight {
    Thin,
    #[default]
    Regular,
    Heavier,
}

impl TextWeight {
    /// On the CSS 100–900 scale. Headings keep their own heavier weights.
    pub fn value(self) -> u16 {
        match self {
            Self::Thin => 300,
            Self::Regular => 400,
            Self::Heavier => 500,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextSize {
    Small,
    #[default]
    Regular,
    Large,
    Larger,
}

impl TextSize {
    /// What every designed font size is multiplied by.
    pub fn scale(self) -> f32 {
        match self {
            Self::Small => 0.9,
            Self::Regular => 1.0,
            Self::Large => 1.15,
            Self::Larger => 1.3,
        }
    }
}

/// An sRGB color, written as `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Accent(u32);

impl Accent {
    /// Reads six hexadecimal digits, with or without a leading `#`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let digits = text.strip_prefix('#').unwrap_or(text);
        if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(digits, 16).ok().map(Self)
    }

    pub(crate) const fn preset(rgb: u32) -> Self {
        Self(rgb)
    }

    /// As `0xrrggbb`.
    pub fn rgb(self) -> u32 {
        self.0
    }

    /// Whether dark text contrasts more with this color than white does, by
    /// WCAG relative luminance.
    pub fn takes_dark_text(self) -> bool {
        let [_, red, green, blue] = self.0.to_be_bytes().map(|channel| {
            let value = f32::from(channel) / 255.0;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * red + 0.7152 * green + 0.0722 * blue > 0.179
    }
}

impl TryFrom<String> for Accent {
    type Error = String;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(&text).ok_or_else(|| format!("invalid color {text:?}"))
    }
}

impl From<Accent> for String {
    fn from(accent: Accent) -> Self {
        format!("#{:06x}", accent.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub appearance: Appearance,
    /// `None` uses the accent of the light or dark palette.
    pub accent: Option<Accent>,
    pub text_weight: TextWeight,
    pub hide_emails: bool,
    pub text_size: TextSize,
    /// Independent of the interface scale, in logical pixels.
    pub code_size: Option<u8>,
    /// A cap on the transcript column, never a minimum window size.
    pub conversation_width: Option<u16>,
    /// An installed family. `None` uses the default.
    pub interface_font: Option<String>,
    /// As `interface_font`, for code and the terminal.
    pub code_font: Option<String>,
    pub reduce_motion: bool,
}

/// Where preferences are kept, and whether "System" reads the desktop's setting.
#[derive(Debug)]
pub struct Store {
    path: Option<PathBuf>,
    pub(super) follows_desktop: bool,
    /// Where the fonts on offer are installed.
    pub(super) font_directories: Vec<PathBuf>,
}

impl Store {
    /// The user's state directory. Without one, nothing is kept.
    pub fn from_environment() -> Self {
        Self {
            path: paths::state_dir(&paths::process_environment)
                .ok()
                .map(|directory| directory.join(FILE_NAME)),
            follows_desktop: true,
            font_directories: super::fonts::system_directories(),
        }
    }

    /// A given file. "System" follows only the window's color scheme, and no
    /// fonts are offered unless [`Store::with_font_directories`] says where.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
            follows_desktop: false,
            font_directories: Vec::new(),
        }
    }

    pub fn with_font_directories(mut self, directories: Vec<PathBuf>) -> Self {
        self.font_directories = directories;
        self
    }

    /// Keeps nothing.
    pub fn in_memory() -> Self {
        Self {
            path: None,
            follows_desktop: false,
            font_directories: Vec::new(),
        }
    }

    /// Another file kept beside this one, if anything is kept.
    pub(in crate::ui) fn sibling(&self, name: &str) -> Option<PathBuf> {
        self.path.as_ref().map(|path| path.with_file_name(name))
    }

    /// A missing file means the defaults. A damaged one is an error.
    pub fn load(&self) -> anyhow::Result<Preferences> {
        let Some(path) = &self.path else {
            return Ok(Preferences::default());
        };
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Preferences::default());
            }
            Err(error) => return Err(error).context("cannot read the appearance preferences"),
        };
        serde_json::from_slice(&bytes)
            .with_context(|| format!("invalid appearance preferences {}", path.display()))
    }

    /// Replaces the file atomically. The last window to save wins.
    pub fn save(&self, preferences: &Preferences) -> anyhow::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let parent = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(parent).context("cannot create the state directory")?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(&serde_json::to_vec(preferences)?)?;
        file.as_file().sync_all()?;
        file.persist(path)
            .context("cannot replace the preferences")?;
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
}
