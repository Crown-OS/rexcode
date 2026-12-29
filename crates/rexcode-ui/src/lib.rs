//! The Rexcode desktop: state, daemon synchronization and views.
//!
//! Only [`ui`] draws. It shows a [`present::Snapshot`] of the [`Controller`],
//! forwards user actions to it and calls [`Controller::tick`] on a timer.
//! No method blocks on the daemon.

pub mod bots;
mod controller;
mod drafts;
pub mod files;
pub mod fonts;
pub mod index;
pub mod model;
pub mod new_chat;
pub mod present;
pub mod queue;
pub mod sanitize;
pub mod tasks;
pub mod terminal;
pub mod ui;
pub mod worker;

pub use controller::Controller;
