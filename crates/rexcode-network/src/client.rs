//! The connecting side.

use std::io::{self, Read};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use rexcode_cli::wire;
use rexcode_protocol::{PROTOCOL_VERSION, Request, Response};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, StreamOwned};

use crate::transport::{self, Greeting, Hello, IO_TIMEOUT, Timed};
use crate::{Identity, address, tls};

/// Longer than the host allows its daemon.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(90);

/// Connects to one host at an explicit address.
pub struct RemoteClient {
    address: SocketAddr,
    name: ServerName<'static>,
    server: CertificateDer<'static>,
    config: Arc<ClientConfig>,
}

impl RemoteClient {
    /// `server_name` must appear in the host certificate's subject alternative
    /// names. It defaults to the IP address.
    pub fn new(
        address: SocketAddr,
        server_name: Option<String>,
        identity: &Identity,
        server: CertificateDer<'static>,
    ) -> anyhow::Result<Self> {
        address::check(address)?;
        let name = match server_name {
            Some(name) => ServerName::try_from(name).context("invalid server name")?,
            None => {
                let ip: IpAddr = address.ip();
                ServerName::IpAddress(ip.into())
            }
        };
        Ok(Self {
            address,
            name,
            config: tls::client_config(identity, server.clone())?,
            server,
        })
    }

    pub fn connect(&self, project: &str) -> anyhow::Result<RemoteSession> {
        let socket = TcpStream::connect_timeout(&self.address, IO_TIMEOUT)
            .with_context(|| format!("cannot connect to {}", self.address))?;
        let mut socket = Timed::new(socket, IO_TIMEOUT);
        let mut connection = ClientConnection::new(Arc::clone(&self.config), self.name.clone())?;
        while connection.is_handshaking() {
            connection
                .complete_io(&mut socket)
                .context("TLS handshake failed")?;
        }
        ensure!(
            connection.peer_certificates().and_then(<[_]>::first) == Some(&self.server),
            "the host certificate is not the provisioned one"
        );
        let mut stream = StreamOwned::new(connection, socket);
        let hello = Hello {
            version: PROTOCOL_VERSION,
            project: project.into(),
        };
        transport::send(&mut stream, &hello, wire::MAX_REQUEST_BYTES)?;
        // Under TLS 1.3 a rejected client certificate is reported here.
        match transport::receive(&mut stream, wire::MAX_REQUEST_BYTES)? {
            Greeting::Ready => Ok(RemoteSession {
                stream: Some(stream),
            }),
            Greeting::Denied => bail!("the host denied access to this project"),
        }
    }
}

/// An authorized connection carrying one request at a time. After an error it
/// is unusable. As with the local client, retry a command with the identical
/// request so that it is applied once.
pub struct RemoteSession {
    stream: Option<StreamOwned<ClientConnection, Timed>>,
}

impl RemoteSession {
    pub fn send(&mut self, request: &Request) -> anyhow::Result<Response> {
        // No request identifiers on this stream. Discard the connection on
        // any I/O error so a late reply cannot satisfy another request.
        let mut stream = self
            .stream
            .take()
            .context("session closed, reconnect before retrying")?;
        stream.sock.allow(RESPONSE_TIMEOUT);
        transport::send(&mut stream, request, wire::MAX_REQUEST_BYTES)?;
        let reply = transport::receive(&mut stream, wire::MAX_RESPONSE_BYTES)?;
        self.stream = Some(stream);
        Ok(reply)
    }

    /// Waits for the host to close an idle session, as it does on revocation.
    pub fn wait_closed(&mut self, timeout: Duration) -> anyhow::Result<()> {
        let Some(mut stream) = self.stream.take() else {
            return Ok(());
        };
        stream.sock.allow(timeout);
        match stream.read(&mut [0]) {
            Ok(0) => Ok(()),
            Ok(_) => bail!("the host sent unrequested data"),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                self.stream = Some(stream);
                bail!("the session is still open")
            }
            Err(_) => Ok(()),
        }
    }
}
