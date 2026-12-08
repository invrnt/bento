//! Port of `bento/infrastructure/loopback.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Loopback listeners the API serves on (desktop sidecar, headless `--ephemeral`, Android engine).
//!
//! Kept free of CLI/migration/server imports so embedded hosts can bind without the desktop launcher.

use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener};

pub const LOOPBACK_HOSTS: [&str; 2] = ["127.0.0.1", "::1"];
const LISTEN_BACKLOG: u32 = 2048;

/// A listening socket on an OS-assigned port of `host`, which must be a loopback address.
///
/// Inside a tokio runtime the socket listens with the Python backlog (2048); outside one, with the standard
/// library's. The listener is returned in blocking mode: call `set_nonblocking(true)` before handing it to
/// `tokio::net::TcpListener::from_std`.
pub fn bind_loopback_listener(host: &str) -> io::Result<TcpListener> {
    if !LOOPBACK_HOSTS.contains(&host) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Only loopback listeners are allowed",
        ));
    }
    let ip: IpAddr = host
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Only loopback listeners are allowed"))?;
    let address = SocketAddr::new(ip, 0);
    let listener = if tokio::runtime::Handle::try_current().is_ok() {
        let socket = if ip.is_ipv6() {
            tokio::net::TcpSocket::new_v6()?
        } else {
            tokio::net::TcpSocket::new_v4()?
        };
        socket.bind(address)?;
        socket.listen(LISTEN_BACKLOG)?.into_std()?
    } else {
        TcpListener::bind(address)?
    };
    listener.set_nonblocking(false)?;
    Ok(listener)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_loopback_hosts() {
        for host in ["0.0.0.0", "192.168.1.2", "localhost", "::", ""] {
            let error = bind_loopback_listener(host).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{host:?}");
        }
    }

    #[test]
    fn binds_an_os_assigned_loopback_port() {
        let listener = bind_loopback_listener("127.0.0.1").unwrap();
        let address = listener.local_addr().unwrap();
        assert!(address.ip().is_loopback() && address.port() != 0);
    }

    #[tokio::test]
    async fn binds_inside_a_runtime_with_the_large_backlog() {
        let listener = bind_loopback_listener("127.0.0.1").unwrap();
        let address = listener.local_addr().unwrap();
        assert!(address.ip().is_loopback() && address.port() != 0);
        let _client = std::net::TcpStream::connect(address).unwrap();
        let (_server, peer) = listener.accept().unwrap();
        assert!(peer.ip().is_loopback());
    }
}
