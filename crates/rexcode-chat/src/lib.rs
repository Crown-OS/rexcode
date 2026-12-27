//! Client-side chat model over the daemon's command and event protocol.
//!
//! The daemon's journal stays authoritative for conversations. This crate keeps
//! what the journal does not: drafts, the offline queue, pins, archive flags,
//! copied fork history, a search index and delegated tasks. All of it lives in
//! its own SQLite database.
//!
//! - Every mutation is one transaction.
//! - Drafts and queued messages carry revisions; a stale edit is a [`Conflict`].
//! - A queued message keeps its command ID across resends, so the daemon
//!   records it once.
//! - A delegated result is queued for the parent in the same transaction that
//!   completes the task, so it is handed over once.

pub mod arguments;
mod delegation;
mod error;
mod flush;
mod history;
mod queue;
mod schema;
mod store;

pub use delegation::{Delegation, DelegationStatus};
pub use error::{ChatError, Conflict};
pub use flush::{FlushReport, Transport};
pub use history::{HistoryMessage, SearchHit};
pub use queue::{Phase, QueueItem};
pub use store::{Chat, ChatStore, Draft, Origin, new_id};
