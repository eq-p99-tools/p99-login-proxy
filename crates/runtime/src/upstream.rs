//! Parse and resolve upstream login server endpoints.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use proxy_core::split_host_port;
use tracing::warn;

/// How long to wait before the next try to find the login server.
const RETRY: Duration = Duration::from_secs(5);

/// Normalize mapped IPv6 addresses so peer comparisons match Python's IPv4 `EQEMU_ADDR`.
pub fn normalize_addr(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V6(v6) => v6
            .ip()
            .to_ipv4_mapped()
            .map(|v4| SocketAddr::new(IpAddr::V4(v4), v6.port()))
            .unwrap_or(addr),
        other => other,
    }
}

/// True when *peer* is the resolved upstream login server (IP + port).
pub fn is_upstream_peer(peer: SocketAddr, upstream: SocketAddr) -> bool {
    normalize_addr(peer) == normalize_addr(upstream)
}

/// Repeats an attempt until it works. At sign-in and after sleep, the network can
/// come up later than the proxy. *on_error* hears each new failure once.
pub(crate) async fn until_ok<T, F>(
    mut attempt: impl FnMut() -> F,
    mut on_error: impl FnMut(&str),
) -> T
where
    F: Future<Output = Result<T, String>>,
{
    let mut told = false;
    let mut reported: Option<String> = None;
    loop {
        match attempt().await {
            Ok(value) => return value,
            Err(error) => {
                if reported.as_deref() != Some(error.as_str()) {
                    if !told {
                        warn!(%error, "login server not reachable yet, still trying");
                        told = true;
                    }
                    on_error(&error);
                    reported = Some(error);
                }
            }
        }
        tokio::time::sleep(RETRY).await;
    }
}

pub async fn resolve_upstream(host: &str, port: u16) -> Result<SocketAddr, String> {
    let (host_only, port) = split_host_port(host, port);
    if host_only.is_empty() {
        return Err("upstream host is empty".into());
    }

    let target = format!("{host_only}:{port}");

    if let Ok(ip) = host_only.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }

    match tokio::net::lookup_host(&target).await {
        Ok(addrs) => {
            // Match Python `socket.gethostbyname`: prefer the first IPv4 answer.
            let mut fallback = None;
            for addr in addrs {
                match addr {
                    SocketAddr::V4(_) => return Ok(addr),
                    other if fallback.is_none() => fallback = Some(other),
                    _ => {}
                }
            }
            if let Some(addr) = fallback {
                return Ok(addr);
            }
        }
        Err(e) => return Err(format!("could not resolve upstream {target}: {e}")),
    }

    Err(format!("could not resolve upstream {target}"))
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

    use super::split_host_port;
    use super::{is_upstream_peer, normalize_addr, until_ok};

    #[tokio::test(start_paused = true)]
    async fn tries_until_the_network_is_up() {
        let mut tries = 0;
        let mut reported = Vec::new();
        let found = until_ok(
            || {
                tries += 1;
                std::future::ready(if tries < 3 {
                    Err("no network".to_string())
                } else {
                    Ok("found")
                })
            },
            |error| reported.push(error.to_string()),
        )
        .await;
        assert_eq!((found, tries), ("found", 3));
        assert_eq!(reported, vec!["no network".to_string()]);
    }

    #[test]
    fn splits_host_and_port() {
        assert_eq!(
            split_host_port("login.eqemulator.net:5998", 6000),
            ("login.eqemulator.net".into(), 5998)
        );
    }

    #[test]
    fn uses_default_port_when_missing() {
        assert_eq!(
            split_host_port("login.eqemulator.net", 5998),
            ("login.eqemulator.net".into(), 5998)
        );
    }

    #[test]
    fn upstream_peer_matches_ipv4_mapped_ipv6() {
        let upstream = SocketAddr::from((Ipv4Addr::new(70, 35, 159, 39), 5998));
        let mapped = SocketAddr::from((Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x4623, 0x9f27), 5998));
        assert!(is_upstream_peer(mapped, upstream));
        assert_eq!(normalize_addr(mapped), upstream);
    }
}
