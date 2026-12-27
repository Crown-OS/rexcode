//! PTY sessions that outlive their clients.
//!
//! [`Manager`] owns the processes, [`Server`] exposes it on a same-user Unix
//! socket and [`Client`] talks to that socket. Nothing listens on a network.

mod client;
mod manager;
mod protocol;
mod replay;
mod screen;
mod server;
mod session;
mod socket;

pub use client::Client;
pub use manager::{Limits, Manager};
pub use protocol::{
    Chunk, Exit, MAX_INPUT_BYTES, Request, Response, SessionInfo, Size, Snapshot, SpawnSpec,
};
pub use server::Server;
pub use session::Session;
pub use socket::{runtime_dir, socket_path};
