//! Restricts both ends to loopback, LAN and tailnet addresses.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use anyhow::ensure;

/// Accepts loopback, RFC 1918, IPv4 link-local, the tailnet range
/// 100.64.0.0/10 and IPv6 unique local addresses (which include Tailscale's).
/// Wildcard, multicast and public addresses are refused.
pub fn check(address: SocketAddr) -> anyhow::Result<()> {
    let allowed = match address.ip() {
        IpAddr::V4(ip) => {
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || is_tailnet(ip)
        }
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
    };
    ensure!(
        allowed,
        "{} is not a specific loopback, LAN or tailnet address",
        address.ip()
    );
    Ok(())
}

fn is_tailnet(ip: Ipv4Addr) -> bool {
    let [first, second, ..] = ip.octets();
    first == 100 && (64..128).contains(&second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_local_and_tailnet_addresses() -> anyhow::Result<()> {
        for text in [
            "127.0.0.1:1",
            "10.1.2.3:1",
            "172.16.0.1:1",
            "192.168.1.2:1",
            "100.64.0.1:1",
            "100.127.255.254:1",
            "[::1]:1",
            "[fd7a:115c:a1e0::1]:1",
        ] {
            check(text.parse()?)?;
        }
        for text in [
            "0.0.0.0:1",
            "[::]:1",
            "8.8.8.8:1",
            "100.63.0.1:1",
            "100.128.0.1:1",
            "224.0.0.1:1",
            "255.255.255.255:1",
            "[2001:db8::1]:1",
            "[::ffff:192.168.1.2]:1",
        ] {
            assert!(check(text.parse()?).is_err(), "accepted {text}");
        }
        Ok(())
    }
}
