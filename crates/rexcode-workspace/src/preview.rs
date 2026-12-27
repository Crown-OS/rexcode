//! Previews of local servers that the user names explicitly.
//!
//! Nothing is discovered, proxied or opened automatically.

use std::ffi::OsStr;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::{Error, Result};

const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

/// An HTTP URL with an explicit port on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    url: String,
    addresses: Vec<SocketAddr>,
}

impl Preview {
    pub fn parse(url: &str) -> Result<Self> {
        let invalid = |reason: &str| Error::InvalidPreview(reason.into());
        // Browsers reinterpret backslashes, whitespace and non-ASCII hosts.
        if !url.bytes().all(|b| b.is_ascii_graphic() && b != b'\\') {
            return Err(invalid("use printable ASCII without spaces or backslashes"));
        }
        let rest = url
            .strip_prefix("http://")
            .or_else(|| url.strip_prefix("https://"))
            .ok_or_else(|| invalid("use http or https"))?;
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let (host, port) = authority
            .rsplit_once(':')
            .ok_or_else(|| invalid("name a port"))?;
        if !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid("name a port"));
        }
        let port: u16 = port.parse().map_err(|_| invalid("name a port"))?;
        if port == 0 {
            return Err(invalid("name a port"));
        }
        let hosts = match host {
            "localhost" => vec![
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                IpAddr::V6(Ipv6Addr::LOCALHOST),
            ],
            "[::1]" => vec![IpAddr::V6(Ipv6Addr::LOCALHOST)],
            other => match other.parse::<Ipv4Addr>() {
                Ok(address) if address.is_loopback() => vec![IpAddr::V4(address)],
                _ => return Err(invalid("the host must be this machine's loopback")),
            },
        };
        Ok(Self {
            url: url.into(),
            addresses: hosts
                .into_iter()
                .map(|host| SocketAddr::new(host, port))
                .collect(),
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Whether something accepts connections on the port.
    pub fn is_listening(&self) -> bool {
        self.addresses
            .iter()
            .any(|address| TcpStream::connect_timeout(address, CONNECT_TIMEOUT).is_ok())
    }

    /// Opens the URL in the default browser.
    pub fn open(&self) -> Result<()> {
        self.open_with("xdg-open")
    }

    pub fn open_with(&self, opener: impl AsRef<OsStr>) -> Result<()> {
        let status = Command::new(opener)
            .arg(&self.url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("the browser opener failed: {status}")).into())
        }
    }
}
