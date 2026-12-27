//! Remote access to a Rexcode daemon between Linux peers over mutual TLS.
//!
//! Nothing listens until [`Host::start`] is given an explicit address. There is
//! no discovery and no automatic connection. See the crate README.

pub mod address;
pub mod cli;
mod client;
mod grants;
mod host;
mod tls;
mod transport;

pub use client::{RemoteClient, RemoteSession};
pub use grants::{GrantStore, Grants, Peer};
pub use host::{Host, HostConfig};
pub use tls::Identity;
pub use transport::{Greeting, Hello};

/// DER certificate, as loaded by [`load_certificate`].
pub use rustls::pki_types::CertificateDer;
pub use tls::load_certificate;
