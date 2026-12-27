//! Project workbench operations for Rexcode.
//!
//! File access goes through a [`cap_std`] directory handle for the project
//! root. Paths are relative, symbolic links are never followed and `.git` is
//! not accessible. Approved actions are ordinary processes with the user's
//! authority; containment does not sandbox them.

pub mod actions;
mod error;
mod files;
mod path;
pub mod preview;
mod save;
mod search;
mod watch;

pub use error::{Error, Result};
pub use files::{Document, Entry, EntryKind, Listing, MAX_FILE_BYTES, Workspace};
pub use path::RelativePath;
pub use save::{Revision, Saved};
pub use search::{Match, SearchOptions, SearchResults};
pub use watch::{Change, ChangeKind, Watcher};
