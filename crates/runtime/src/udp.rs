use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use tokio::net::UdpSocket;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::config::{ProxyLocalData, ProxyRuntimeConfig};
use crate::events::{AppEvent, ProxyStatus};
use crate::proxy::LoginProxyEngine;
use crate::status::{set_upstream_error, SnapshotTx};
use crate::upstream::{is_upstream_peer, resolve_upstream, until_ok};
use crate::websocket::{LoginAuthResult, SsoClient};

pub struct UdpProxyHandle {
    pub(crate) requests: crate::ma_login::Requests,
    pub listen_addr: SocketAddr,
    cancel: CancellationToken,
    update_tx: tokio::sync::mpsc::UnboundedSender<ProxyRuntimeUpdate>,
    task: tokio::task::JoinHandle<()>,
}

enum ProxyRuntimeUpdate {
    LocalData(ProxyLocalData),
    SsoClient(Option<SsoClient>),
}

impl UdpProxyHandle {
    pub async fn start(
        config: ProxyRuntimeConfig,
        local: ProxyLocalData,
        cancel: CancellationToken,
        event_tx: tokio::sync::mpsc::Sender<AppEvent>,
        snapshot_tx: Option<SnapshotTx>,
        sso: Option<SsoClient>,
    ) -> Result<Self, String> {
        // EQ talks to `socket` on the configured (normally loopback) address. The login
        // server talks to `upstream_socket`, an ephemeral one: a socket bound to loopback
        // cannot reach an external host on Windows (WSAENETUNREACH).
        let bind_addr = format!("{}:{}", config.listen_host, config.listen_port);
        let socket = UdpSocket::bind(&bind_addr)
            .await
            .map_err(|e| format!("bind {bind_addr}: {e}"))?;
        let local_addr = socket.local_addr().map_err(|e| e.to_string())?;
        info!(
            listen = %local_addr,
            proxy_only = config.proxy_only,
            "UDP login proxy started"
        );

        let stats = Arc::new(Mutex::new(ProxyStatus {
            listen_address: local_addr.to_string(),
            lifecycle: proxy_core::model::ProxyLifecycle::Running,
            ..Default::default()
        }));
        let stats_task = stats.clone();
        let child = cancel.child_token();
        let (update_tx, mut update_rx) = tokio::sync::mpsc::unbounded_channel();

        let requests = crate::ma_login::Requests::default();
        let bound = requests.clone();
        let task = tokio::spawn(async move {
            let (upstream, upstream_socket) = tokio::select! {
                _ = child.cancelled() => return,
                found = find_upstream(&config, &socket, snapshot_tx.as_ref()) => found,
            };
            info!(%upstream, "found the login server");
            let mut active_sso = sso;
            let mut engine = LoginProxyEngine::with_sso(config, local, active_sso.clone());
            engine.requests = bound;
            let mut client_buf = vec![0u8; 65535];
            let mut upstream_buf = vec![0u8; 65535];
            loop {
                let recv = tokio::select! {
                    _ = child.cancelled() => break,
                    Some(update) = update_rx.recv() => {
                        match update {
                            ProxyRuntimeUpdate::LocalData(local) => engine.set_local_data(local),
                            ProxyRuntimeUpdate::SsoClient(sso) => {
                                engine.set_sso_client(sso.clone());
                                active_sso = sso;
                            }
                        }
                        continue;
                    }
                    recv = socket.recv_from(&mut client_buf) => {
                        recv.map(|(len, peer)| (&client_buf[..len], peer))
                    }
                    recv = upstream_socket.recv_from(&mut upstream_buf) => match recv {
                        Ok((_, peer)) if !is_upstream_peer(peer, upstream) => continue,
                        recv => recv.map(|(len, _)| (&upstream_buf[..len], upstream)),
                    }
                };
                let (packet, peer) = match recv {
                    Ok(received) => received,
                    Err(e) => {
                        error!("udp recv error: {e}");
                        continue;
                    }
                };
                let mut actions = engine.on_datagram(packet, peer, upstream);
                let mut login_notes = None;

                if let Some(pending) = actions.sso_pending.take() {
                    if let Some(ref client) = active_sso {
                        let auth = client.request_login_auth(&pending.username).await;
                        login_notes = login_notes_event(&pending.username, &auth);
                        if let Some(ref reason) = auth.error {
                            let _ = event_tx
                                .send(AppEvent::AuthRejected {
                                    username: pending.username.clone(),
                                    reason: reason.clone(),
                                })
                                .await;
                        }
                        engine.complete_sso_auth(
                            pending,
                            auth.real_user,
                            auth.encrypted_credentials,
                            auth.error,
                            &mut actions,
                        );
                    } else {
                        engine.complete_sso_auth(
                            pending,
                            None,
                            None,
                            Some("SSO client not configured".into()),
                            &mut actions,
                        );
                    }
                }

                engine.finalize_actions(&mut actions);

                if let Some(client) = engine.client_addr() {
                    for out in actions.send_client {
                        if let Err(e) = socket.send_to(&out, client).await {
                            error!(%e, "send to client failed");
                        }
                    }
                } else if !actions.send_client.is_empty() {
                    warn!(
                        count = actions.send_client.len(),
                        "dropping server packet(s): no EQ client bound"
                    );
                }
                for out in actions.send_upstream {
                    if let Err(e) = upstream_socket.send_to(&out, upstream).await {
                        error!(%e, "send to upstream failed");
                    }
                }
                // After the forward above, so showing notes never delays the login.
                if let Some(event) = login_notes {
                    if event_tx.try_send(event).is_err() {
                        warn!("event channel full; dropped login notes event");
                    }
                }
                if actions.client_disconnected {
                    let _ = event_tx
                        .send(AppEvent::ProxyStatus {
                            status: ProxyStatus {
                                client_connected: false,
                                ..Default::default()
                            },
                        })
                        .await;
                }
                if !is_upstream_peer(peer, upstream) && engine.client_addr() == Some(peer) {
                    let mut s = stats_task.lock().await;
                    s.packets_forwarded += 1;
                    s.client_connected = true;
                    let _ = event_tx
                        .send(AppEvent::UserConnected {
                            endpoint: peer.to_string(),
                        })
                        .await;
                }
                if actions.connection_started {
                    let _ = event_tx.send(AppEvent::ConnectionStarted).await;
                }
                if actions.connection_completed {
                    let _ = event_tx.send(AppEvent::ConnectionCompleted).await;
                }
                if let Some((alias, account, method)) = actions.login_proxied.take() {
                    let _ = event_tx
                        .send(AppEvent::LoginProxied {
                            alias,
                            account,
                            method,
                        })
                        .await;
                } else if let Some(method) = actions.login_method {
                    let user = actions.sso_username.unwrap_or_default();
                    let _ = event_tx
                        .send(AppEvent::Activity {
                            message: format!("login method={method} user={user}"),
                        })
                        .await;
                }
            }
            info!("UDP proxy stopped");
        });

        Ok(Self {
            requests,
            listen_addr: local_addr,
            cancel,
            update_tx,
            task,
        })
    }

    pub fn update_local_data(&self, local: ProxyLocalData) {
        let _ = self.update_tx.send(ProxyRuntimeUpdate::LocalData(local));
    }

    pub fn update_sso_client(&self, sso: Option<SsoClient>) {
        let _ = self.update_tx.send(ProxyRuntimeUpdate::SsoClient(sso));
    }

    pub async fn stop(self) {
        self.cancel.cancel();
        let _ = self.task.await;
    }
}

/// The `LoginNotes` event for a successful SSO auth whose account has notes.
fn login_notes_event(username: &str, auth: &LoginAuthResult) -> Option<AppEvent> {
    if auth.error.is_some() {
        return None;
    }
    let notes = auth.notes.clone().filter(|n| !n.is_empty())?;
    Some(AppEvent::LoginNotes {
        username: username.to_string(),
        account: auth
            .real_user
            .clone()
            .unwrap_or_else(|| username.to_string()),
        notes,
    })
}

/// Waits for the login server and then drops what EQ sent meanwhile. EQ repeats
/// its current request, and older ones belong to logins it has given up. The
/// server would answer only the oldest of them.
async fn find_upstream(
    config: &ProxyRuntimeConfig,
    eq: &UdpSocket,
    snapshot_tx: Option<&SnapshotTx>,
) -> (SocketAddr, UdpSocket) {
    let found = until_ok(
        || async {
            let upstream = resolve_upstream(&config.upstream_host, config.upstream_port).await?;
            let socket = bind_upstream(upstream)
                .await
                .map_err(|e| format!("bind upstream socket: {e}"))?;
            Ok((upstream, socket))
        },
        |error| {
            if let Some(tx) = snapshot_tx {
                tx.send_modify(|snap| set_upstream_error(snap, Some(error.to_owned())));
            }
        },
    )
    .await;
    if let Some(tx) = snapshot_tx {
        tx.send_modify(|snap| set_upstream_error(snap, None));
    }
    let mut buf = [0; 2048];
    while eq.try_recv_from(&mut buf).is_ok() {}
    found
}

/// An ephemeral socket in the upstream's family. The OS picks route and source address
/// for each datagram. Connecting the socket would pin the address of this moment, and
/// once a network change takes that away, nothing could be sent any more.
async fn bind_upstream(upstream: SocketAddr) -> std::io::Result<UdpSocket> {
    let ip = match upstream {
        SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    };
    UdpSocket::bind((ip, 0)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::LoginNotes;

    fn auth(notes: Option<LoginNotes>, error: Option<&str>) -> LoginAuthResult {
        LoginAuthResult {
            real_user: Some("realbot01".into()),
            encrypted_credentials: Some(vec![1, 2, 3]),
            error: error.map(str::to_string),
            notes,
        }
    }

    fn notes() -> LoginNotes {
        LoginNotes {
            account: Some("Kael factioned".into()),
            characters: [("Zzzz".to_string(), "Bound in Kael".to_string())].into(),
        }
    }

    #[tokio::test]
    async fn drops_what_waited_and_reads_what_comes_next() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let eq = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let send = |packet| eq.send_to(packet, socket.local_addr().unwrap()).unwrap();
        send(b"older");
        send(b"old");
        socket.readable().await.unwrap();
        find_upstream(&ProxyRuntimeConfig::loopback_test(5998, 0), &socket, None).await;
        send(b"new");
        let mut buf = [0; 16];
        let (len, _) = socket.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..len], b"new");
    }

    #[tokio::test]
    async fn the_upstream_socket_pins_no_address() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let socket = bind_upstream(server.local_addr().unwrap()).await.unwrap();
        assert!(socket.local_addr().unwrap().ip().is_unspecified());
    }

    #[test]
    fn login_notes_event_for_successful_auth_with_notes() {
        match login_notes_event("mytag", &auth(Some(notes()), None)) {
            Some(AppEvent::LoginNotes {
                username,
                account,
                notes: got,
            }) => {
                assert_eq!(username, "mytag");
                assert_eq!(account, "realbot01");
                assert_eq!(got, notes());
            }
            other => panic!("expected LoginNotes, got {other:?}"),
        }
    }

    #[test]
    fn no_login_notes_event_without_notes_or_on_error() {
        assert!(login_notes_event("mytag", &auth(None, None)).is_none());
        assert!(login_notes_event("mytag", &auth(Some(LoginNotes::default()), None)).is_none());
        assert!(login_notes_event("mytag", &auth(Some(notes()), Some("denied"))).is_none());
    }
}
