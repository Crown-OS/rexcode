//! A small MCP client for local servers speaking newline-delimited JSON-RPC
//! over stdio: tool discovery, and tool calls that each need an approval.
//!
//! Every request has a deadline and every buffer has a limit. A server is
//! untrusted: its text must pass through [`printable`] before reaching a
//! terminal.

pub mod cli;
mod client;
mod display;
mod error;
pub mod terminal;
mod transport;

pub use client::{CallOutcome, CallRequest, Client, Decision, Limits, Tool};
pub use display::printable;
pub use error::Error;
