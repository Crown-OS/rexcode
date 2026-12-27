use std::fmt;
use std::str::FromStr;

use serde::{Serialize, Serializer};

use crate::{Error, Repository, Result};

/// What a caller reviewed: the checked out branch, its commit and the index.
///
/// The text form is `HEAD:INDEX:BRANCH`. It does not cover unstaged or
/// untracked file contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    /// Commit at HEAD, absent before the first commit.
    pub head: Option<String>,
    /// Tree that the index would commit, absent while it has conflicts.
    pub index_tree: Option<String>,
    /// Full ref name, absent when HEAD is detached.
    pub branch: Option<String>,
}

const UNBORN: &str = "unborn";
const CONFLICTED: &str = "conflicted";

impl fmt::Display for Revision {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}:{}:{}",
            self.head.as_deref().unwrap_or(UNBORN),
            self.index_tree.as_deref().unwrap_or(CONFLICTED),
            self.branch.as_deref().unwrap_or_default(),
        )
    }
}

impl FromStr for Revision {
    type Err = Error;

    fn from_str(token: &str) -> Result<Self> {
        // Ref names cannot contain a colon.
        let parts: Vec<&str> = token.split(':').collect();
        let [head, index_tree, branch] = parts[..] else {
            return Err(Error::InvalidRevisionToken);
        };
        let object = |text: &str, absent: &str| {
            if text == absent {
                Ok(None)
            } else if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                Ok(Some(text.to_string()))
            } else {
                Err(Error::InvalidRevisionToken)
            }
        };
        if !(branch.is_empty() || branch.starts_with("refs/heads/")) {
            return Err(Error::InvalidRevisionToken);
        }
        Ok(Self {
            head: object(head, UNBORN)?,
            index_tree: object(index_tree, CONFLICTED)?,
            branch: (!branch.is_empty()).then(|| branch.to_string()),
        })
    }
}

impl Serialize for Revision {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl Repository {
    pub fn revision(&self) -> Result<Revision> {
        let index_tree = if self.git(["ls-files", "--unmerged", "-z"])?.is_empty() {
            Some(crate::process::line(self.git(["write-tree"])?)?)
        } else {
            None
        };
        Ok(Revision {
            head: self.query(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?,
            index_tree,
            branch: self.query(["symbolic-ref", "--quiet", "HEAD"])?,
        })
    }

    pub(crate) fn expect_revision(&self, expected: &Revision) -> Result<()> {
        let actual = self.revision()?;
        if &actual == expected {
            Ok(())
        } else {
            Err(Error::Stale {
                expected: Box::new(expected.clone()),
                actual: Box::new(actual),
            })
        }
    }
}
