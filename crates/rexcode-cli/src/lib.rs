//! Client side of the local Rexcode daemon connection, for the CLI and desktop.
//!
//! Each connection carries one request and one response, both encoded as a
//! single line of JSON over a same-user Unix socket.

pub mod arguments;
mod client;
pub mod paths;
pub mod peer;
pub mod request;
pub mod wire;

pub use client::{Client, RESPONSE_TIMEOUT};
