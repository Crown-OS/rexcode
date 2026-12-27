use std::fmt;

use crate::{Error, Result};

/// A validated path below a project root. The empty path is the root.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelativePath(Vec<String>);

impl RelativePath {
    pub fn parse(text: &str) -> Result<Self> {
        if text.starts_with('/') || text.contains('\0') {
            return Err(Error::InvalidPath(text.into()));
        }
        let mut components = Vec::new();
        for component in text.split('/') {
            match component {
                "" | "." => {}
                ".." => return Err(Error::InvalidPath(text.into())),
                name if is_protected(name) => return Err(Error::Protected(text.into())),
                name => components.push(name.to_owned()),
            }
        }
        Ok(Self(components))
    }

    pub(crate) fn components(&self) -> &[String] {
        &self.0
    }

    /// Splits into the parent components and the final name.
    pub(crate) fn split(&self) -> Result<(&[String], &str)> {
        match self.0.split_last() {
            Some((name, parents)) => Ok((parents, name)),
            None => Err(Error::NotFile(".".into())),
        }
    }

    pub(crate) fn child(&self, name: &str) -> Self {
        let mut components = self.0.clone();
        components.push(name.to_owned());
        Self(components)
    }
}

impl fmt::Display for RelativePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.join("/"))
    }
}

pub(crate) fn is_protected(name: &str) -> bool {
    name.eq_ignore_ascii_case(".git")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_harmless_components() -> Result<()> {
        assert_eq!(RelativePath::parse("./a//b/")?.to_string(), "a/b");
        assert_eq!(RelativePath::parse(".")?, RelativePath::default());
        Ok(())
    }

    #[test]
    fn rejects_escapes_and_git() {
        for text in ["/etc", "..", "a/../b", "a\0b", ".git", "a/.GIT/config"] {
            assert!(RelativePath::parse(text).is_err(), "accepted {text:?}");
        }
    }
}
