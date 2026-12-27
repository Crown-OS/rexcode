//! Same-user enforcement for both ends of the local socket.

use std::os::unix::net::UnixStream;

use anyhow::{Context, ensure};

/// Fails unless the other end of `stream` runs as this process's user.
pub fn ensure_same_user(stream: &UnixStream) -> anyhow::Result<()> {
    let credentials = rustix::net::sockopt::socket_peercred(stream)
        .context("cannot read socket peer credentials")?;
    ensure!(
        credentials.uid == rustix::process::geteuid(),
        "socket peer belongs to another user"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_own_user() -> anyhow::Result<()> {
        let (near, _far) = UnixStream::pair()?;
        ensure_same_user(&near)
    }
}
