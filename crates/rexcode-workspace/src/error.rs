use std::fmt;
use std::io;

use crate::Revision;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    InvalidPath(String),
    Protected(String),
    Symlink(String),
    NotFile(String),
    TooLarge(String),
    NotText(String),
    ReadOnly(String),
    /// The file is not at the expected revision. `current` is `None` when the
    /// file does not exist.
    Conflict {
        current: Option<Revision>,
    },
    Config(String),
    UnknownAction(String),
    NotApproved {
        name: String,
        digest: Revision,
    },
    InvalidPreview(String),
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath(path) => write!(f, "invalid project path {path:?}"),
            Self::Protected(path) => write!(f, "{path:?} is protected"),
            Self::Symlink(path) => write!(f, "{path:?} is a symbolic link"),
            Self::NotFile(path) => write!(f, "{path:?} is not a regular file"),
            Self::TooLarge(what) => write!(f, "{what:?} is over the size limit"),
            Self::NotText(path) => write!(f, "{path:?} is not UTF-8 text"),
            Self::ReadOnly(path) => write!(f, "{path:?} is read-only"),
            Self::Conflict {
                current: Some(revision),
            } => write!(f, "save conflict: the file is at revision {revision}"),
            Self::Conflict { current: None } => {
                write!(f, "save conflict: the file does not exist")
            }
            Self::Config(reason) => write!(f, "invalid action configuration: {reason}"),
            Self::UnknownAction(name) => write!(f, "unknown action {name:?}"),
            Self::NotApproved { name, digest } => {
                write!(f, "action {name:?} is not approved at digest {digest}")
            }
            Self::InvalidPreview(reason) => write!(f, "invalid preview URL: {reason}"),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rustix::io::Errno> for Error {
    fn from(error: rustix::io::Errno) -> Self {
        Self::Io(error.into())
    }
}
