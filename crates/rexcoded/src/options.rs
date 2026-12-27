use anyhow::{Context, bail, ensure};

pub const USAGE: &str = "usage: rexcoded [--provider mock|claude|codex|acp]";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Provider {
    #[default]
    Mock,
    Claude,
    Codex,
    Acp,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Mock => "mock",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Acp => "acp",
        }
    }

    /// Parses the arguments that follow the program name.
    pub fn from_arguments(arguments: impl IntoIterator<Item = String>) -> anyhow::Result<Self> {
        let mut arguments = arguments.into_iter();
        let Some(option) = arguments.next() else {
            return Ok(Self::default());
        };
        ensure!(option == "--provider", USAGE);
        let provider = match arguments.next().context(USAGE)?.as_str() {
            "mock" => Self::Mock,
            "claude" => Self::Claude,
            "codex" => Self::Codex,
            "acp" => Self::Acp,
            _ => bail!(USAGE),
        };
        ensure!(arguments.next().is_none(), USAGE);
        Ok(provider)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_words(words: &[&str]) -> anyhow::Result<Provider> {
        Provider::from_arguments(words.iter().map(|word| word.to_string()))
    }

    #[test]
    fn selects_a_provider() -> anyhow::Result<()> {
        assert_eq!(parse_words(&[])?, Provider::Mock);
        assert_eq!(parse_words(&["--provider", "mock"])?, Provider::Mock);
        assert_eq!(parse_words(&["--provider", "claude"])?, Provider::Claude);
        Ok(())
    }

    #[test]
    fn rejects_other_arguments() {
        for words in [
            vec!["--provider"],
            vec!["--provider", "other"],
            vec!["--provider", "mock", "extra"],
            vec!["--listen"],
        ] {
            assert!(parse_words(&words).is_err(), "accepted {words:?}");
        }
    }
}
