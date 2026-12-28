//! Appearance and notification preferences, and the file that keeps them
//! between launches.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::Context;
use rexcode_cli::paths;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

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
    // Stored as "off", so that older files and the default leave these on.
    #[serde(default)]
    pub notifications_off: bool,
    #[serde(default)]
    pub sounds_off: bool,
    #[serde(default)]
    pub completion_sound_off: bool,
    /// Named themes, oldest first.
    #[serde(default, deserialize_with = "saved_themes")]
    pub themes: Vec<SavedTheme>,
}

/// The notification choices within [`Preferences`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) struct Alerts {
    pub notifications: bool,
    pub sounds: bool,
    pub completion_sound: bool,
}

impl Alerts {
    pub(in crate::ui) fn of(preferences: &Preferences) -> Self {
        Self {
            notifications: !preferences.notifications_off,
            sounds: !preferences.sounds_off,
            completion_sound: !preferences.completion_sound_off,
        }
    }

    fn write(self, preferences: &mut Preferences) {
        preferences.notifications_off = !self.notifications;
        preferences.sounds_off = !self.sounds;
        preferences.completion_sound_off = !self.completion_sound;
    }
}

/// The most themes the library keeps.
pub(super) const MAX_SAVED_THEMES: usize = 32;

/// The appearance values of a theme, under the name the user gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedTheme {
    pub name: String,
    pub appearance: Appearance,
    pub accent: Option<Accent>,
    pub text_weight: TextWeight,
}

fn saved_themes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<SavedTheme>, D::Error> {
    let themes = Vec::<SavedTheme>::deserialize(deserializer)?;
    let named = |theme: &SavedTheme| {
        super::templates::checked_name(&theme.name).is_ok_and(|name| name == theme.name)
    };
    if themes.len() > MAX_SAVED_THEMES || !themes.iter().all(named) {
        return Err(D::Error::custom("invalid theme library"));
    }
    Ok(themes)
}

/// Where preferences are kept, and whether "System" reads the desktop's setting.
#[derive(Debug)]
pub struct Store {
    path: Option<PathBuf>,
    pub(super) follows_desktop: bool,
    /// Where the fonts on offer are installed.
    pub(super) font_directories: Vec<PathBuf>,
    /// The choices made through [`Store::save_alerts`], shared with every
    /// [`Store::share`]. The appearance controls save their own copy of the
    /// preferences, which must not bring back older choices.
    alerts: Arc<Mutex<Option<Alerts>>>,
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
            alerts: Arc::default(),
        }
    }

    /// A given file. "System" follows only the window's color scheme, and no
    /// fonts are offered unless [`Store::with_font_directories`] says where.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
            follows_desktop: false,
            font_directories: Vec::new(),
            alerts: Arc::default(),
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
            alerts: Arc::default(),
        }
    }

    /// Another handle on the same file and notification choices.
    pub(in crate::ui) fn share(&self) -> Self {
        Self {
            path: self.path.clone(),
            follows_desktop: self.follows_desktop,
            font_directories: self.font_directories.clone(),
            alerts: self.alerts.clone(),
        }
    }

    /// Saves the notification choices, leaving the rest of the file as it is.
    /// A damaged file is an error and is not overwritten.
    pub(in crate::ui) fn save_alerts(&self, alerts: Alerts) -> anyhow::Result<()> {
        // Recorded first: if writing fails, a later save still includes them.
        *self.alerts.lock().unwrap_or_else(PoisonError::into_inner) = Some(alerts);
        self.save(&self.load()?)
    }

    /// Another file kept beside this one, if anything is kept.
    pub(in crate::ui) fn sibling(&self, name: &str) -> Option<PathBuf> {
        self.path.as_ref().map(|path| path.with_file_name(name))
    }

    /// A missing file means the defaults. A damaged one is an error.
    pub fn load(&self) -> anyhow::Result<Preferences> {
        self.load_or_default(Appearance::System)
    }

    pub(super) fn load_or_default(&self, appearance: Appearance) -> anyhow::Result<Preferences> {
        let defaults = || Preferences {
            appearance,
            ..Preferences::default()
        };
        let Some(path) = &self.path else {
            return Ok(defaults());
        };
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(defaults());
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
        let mut preferences = preferences.clone();
        if let Some(alerts) = *self.alerts.lock().unwrap_or_else(PoisonError::into_inner) {
            alerts.write(&mut preferences);
        }
        file.write_all(&serde_json::to_vec(&preferences)?)?;
        file.as_file().sync_all()?;
        file.persist(path)
            .context("cannot replace the preferences")?;
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
}
