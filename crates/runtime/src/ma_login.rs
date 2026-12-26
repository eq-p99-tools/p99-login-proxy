//! One short-lived roster request for the current UDP listener. The password
//! field carries only a correlation marker. It must never be tried upstream.
use crate::{AppSupervisor, SsoClient};
use proxy_core::{
    ma_login::{resolve, LoginPlan, LoginTarget, BLUE, GREEN},
    CredentialRouter,
};
use serde::Deserialize;
use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum World {
    Blue,
    Green,
}

fn world_name(
    known: Option<&'static str>,
    choice: Option<World>,
) -> Result<&'static str, &'static str> {
    match (known, choice) {
        (Some(server), None) => Ok(server),
        (None, Some(World::Blue)) => Ok(BLUE),
        (None, Some(World::Green)) => Ok(GREEN),
        (None, None) => Err("choose-world"),
        (Some(_), Some(_)) => Err("The server changed. Select the row again."),
    }
}

struct Pending {
    marker: String,
    expires: Instant,
    target: LoginTarget,
    plan: LoginPlan,
}

#[derive(Default)]
struct Listener {
    pending: Option<Pending>,
    busy_until: Option<Instant>,
}

#[derive(Clone, Default)]
pub(crate) struct Requests(Arc<Mutex<Listener>>);

const PREFIX: &str = "MA1-";
pub(crate) fn is_marker(s: &str) -> bool {
    s.strip_prefix(PREFIX).is_some_and(|id| {
        id.len() == 12
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

impl Requests {
    fn reserve(&self, target: LoginTarget, plan: LoginPlan) -> Result<String, &'static str> {
        let mut guard = self
            .0
            .lock()
            .map_err(|_| "Restart the proxy and try again.")?;
        let now = Instant::now();
        if guard.busy_until.is_some_and(|end| end > now)
            || guard.pending.as_ref().is_some_and(|p| p.expires > now)
        {
            return Err("A login is already starting. Wait for it to finish.");
        }
        let marker = format!("{PREFIX}{:.12}", uuid::Uuid::new_v4().simple().to_string());
        guard.pending = Some(Pending {
            marker: marker.clone(),
            target,
            plan,
            expires: now + Duration::from_secs(60),
        });
        Ok(marker)
    }

    fn take(&self, marker: &str) -> Option<Pending> {
        let mut guard = self.0.lock().ok()?;
        if guard.pending.as_ref()?.marker != marker {
            return None;
        }
        guard.pending.take().filter(|p| p.expires > Instant::now())
    }

    // One upstream login socket. Reserve it through server selection, not
    // for the lifetime of the resulting world connection.
    pub(crate) fn activity(&self, now: Instant, timeout: Duration) -> bool {
        let Ok(mut guard) = self.0.lock() else {
            return true;
        };
        guard.busy_until = Some(now + timeout);
        guard.pending.as_ref().is_some_and(|p| p.expires > now)
    }

    pub(crate) fn release(&self) {
        if let Ok(mut guard) = self.0.lock() {
            guard.busy_until = None;
        }
    }

    // Recheck ownership on the actual login. The roster or backend can
    // change between a double-click and the client reaching the listener.
    pub(crate) fn accept(
        &self,
        marker: &str,
        alias: &str,
        backend: &str,
        router: &CredentialRouter<'_>,
    ) -> bool {
        self.take(marker).is_some_and(|p| {
            p.plan.login == alias && resolve(&p.target, backend, router).as_ref() == Ok(&p.plan)
        })
    }
}

pub struct Route {
    pub port: u16,
    pub login: String,
    pub server: &'static str,
    pub character: Option<String>,
    pub marker: String,
}

pub struct Handoff {
    pub route: Route,
    pending: Option<Requests>,
}

impl Handoff {
    pub fn accepted(mut self) {
        self.pending = None;
    }
}

impl Drop for Handoff {
    fn drop(&mut self) {
        if let Some(pending) = &self.pending {
            pending.take(&self.route.marker);
        }
    }
}

fn listener_port(addr: std::net::SocketAddr) -> Result<u16, &'static str> {
    if matches!(
        addr.ip(),
        IpAddr::V4(Ipv4Addr::LOCALHOST | Ipv4Addr::UNSPECIFIED)
    ) && addr.port() != 0
    {
        Ok(addr.port())
    } else {
        Err("MA Client needs the proxy to listen on 127.0.0.1.")
    }
}

impl AppSupervisor {
    pub fn ma_handoff(
        &self,
        target: LoginTarget,
        choice: Option<World>,
    ) -> Result<Handoff, &'static str> {
        let udp = self
            .udp
            .as_ref()
            .ok_or("Start the login proxy before using MA Client.")?;
        let port = listener_port(udp.listen_addr)?;
        let client = self.sso_client();
        let config = self.proxy_config();
        if config.des_key_iv.key != protocol::DEFAULT_DES_KEY
            || config.des_key_iv.iv != protocol::DEFAULT_DES_IV
        {
            return Err("MA Client needs the default P99 login settings.");
        }
        let local = self.local_data();
        let cache = client.as_ref().map(SsoClient::cache);
        let snapshot = match &cache {
            Some(cache) => Some(
                cache
                    .try_read()
                    .map_err(|_| "The roster is updating. Try again.")?,
            ),
            None => None,
        };
        let empty = Default::default();
        let router = CredentialRouter {
            proxy_only: config.proxy_only,
            skip_sso_accounts: &config.skip_sso_accounts,
            has_token: client
                .as_ref()
                .is_some_and(|c| c.is_connected() && c.has_credentials()),
            accounts: &local.accounts,
            characters: &local.characters,
            cached_names: snapshot.as_deref().unwrap_or(&empty),
        };
        let plan = resolve(&target, self.sso_backend(), &router)?;
        let server = world_name(plan.server, choice)?;
        let marker = udp.requests.reserve(target, plan.clone())?;
        Ok(Handoff {
            route: Route {
                port,
                login: plan.login,
                server,
                character: plan.character,
                marker,
            },
            pending: Some(udp.requests.clone()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProxyLocalData;
    use crate::{LoginProxyEngine, ProxyActions, ProxyRuntimeConfig, SsoAuthPending};
    use protocol::{build_login_combined, combined::split_combined};

    fn reserve_demo(requests: &Requests) -> Result<String, &'static str> {
        let local = ProxyLocalData::with_account("demo", "demo", "fixture");
        let router = CredentialRouter {
            proxy_only: false,
            skip_sso_accounts: &Default::default(),
            has_token: false,
            accounts: &local.accounts,
            characters: &local.characters,
            cached_names: &Default::default(),
        };
        let target = LoginTarget::LocalAccount {
            account: "demo".into(),
        };
        let plan = resolve(&target, "", &router)?;
        requests.reserve(target, plan)
    }

    #[tokio::test]
    async fn direct_login_reaches_bound_port_and_only_rewrite_reaches_loopback_server() {
        use tokio::{net::UdpSocket, time::timeout};
        assert!(listener_port("192.0.2.1:6000".parse().unwrap()).is_err());
        assert!(listener_port("127.0.0.1:0".parse().unwrap()).is_err());
        assert_eq!(listener_port("0.0.0.0:6123".parse().unwrap()), Ok(6123));
        let upstream = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let cfg = ProxyRuntimeConfig::loopback_test(upstream.local_addr().unwrap().port(), 0);
        let key = cfg.des_key_iv;
        let (tx, _rx) = tokio::sync::mpsc::channel(32);
        let handle = crate::udp::UdpProxyHandle::start(
            cfg,
            ProxyLocalData::with_account("demo", "demo", "fixture"),
            tokio_util::sync::CancellationToken::new(),
            tx,
            None,
        )
        .await
        .unwrap();
        let marker = reserve_demo(&handle.requests).unwrap();
        let port = listener_port(handle.listen_addr).unwrap();
        let dest = (Ipv4Addr::LOCALHOST, port);
        timeout(Duration::from_secs(3), async {
            let mut data = [0u8; 512];
            client
                .send_to(&protocol::build_session_request(), dest)
                .await
                .unwrap();
            let (_, peer) = upstream.recv_from(&mut data).await.unwrap();
            upstream
                .send_to(&protocol::build_session_response(), peer)
                .await
                .unwrap();
            client.recv_from(&mut data).await.unwrap();
            let login =
                |pw| split_combined(&build_login_combined("demo", pw, key).unwrap()).remove(1);
            client.send_to(&login(&marker), dest).await.unwrap();
            let (n, _) = upstream.recv_from(&mut data).await.unwrap();
            assert_eq!(&data[..n], login("fixture"));
        })
        .await
        .unwrap();
        handle.stop().await;
    }

    #[test]
    fn standalone_login_preserves_sequence_crc_and_only_repeats_until_ack() {
        let config = ProxyRuntimeConfig::default();
        let key = config.des_key_iv;
        let mut engine = LoginProxyEngine::new(
            config,
            ProxyLocalData::with_account("demo", "demo", "fixture"),
        );
        let client = "127.0.0.1:51000".parse().unwrap();
        let other = "127.0.0.1:51001".parse().unwrap();
        let upstream = "127.0.0.1:6001".parse().unwrap();
        let marker = reserve_demo(&engine.requests).unwrap();
        engine.on_datagram(&protocol::build_session_request(), client, upstream);
        let mut response = protocol::build_session_response();
        response[10] = 2;
        engine.on_datagram(&response, upstream, upstream);
        let wire = |bytes: &[u8]| protocol::crc::append_crc(bytes, 1, 2);
        let packet = |pw| wire(&split_combined(&build_login_combined("demo", pw, key).unwrap())[1]);
        let login = packet(&marker);
        for _ in 0..2 {
            let mut actions = engine.on_datagram(&login, client, upstream);
            engine.finalize_actions(&mut actions);
            assert_eq!(actions.send_upstream, [packet("fixture")]);
            assert!(engine
                .on_datagram(&login, other, upstream)
                .send_upstream
                .is_empty());
            assert_eq!(engine.client_addr(), Some(client));
        }
        assert!(reserve_demo(&engine.requests).is_err());
        engine.on_datagram(&wire(&protocol::build_ack(1)), upstream, upstream);
        assert!(engine
            .on_datagram(&login, client, upstream)
            .send_upstream
            .is_empty());
        engine.on_datagram(
            &wire(&(protocol::TransportOp::SessionDisconnect as u16).to_be_bytes()),
            client,
            upstream,
        );
        assert!(reserve_demo(&engine.requests).is_ok());
    }

    #[test]
    fn stale_markers_do_not_pass_through_or_change_ordinary_standalone_logins() {
        let config = ProxyRuntimeConfig::default();
        let key = config.des_key_iv;
        let mut engine = LoginProxyEngine::new(config, ProxyLocalData::default());
        let client = "127.0.0.1:51000".parse().unwrap();
        let upstream = "127.0.0.1:6001".parse().unwrap();
        let marker = reserve_demo(&engine.requests).unwrap();
        let combined = build_login_combined("demo", &marker, key).unwrap();
        assert!(engine
            .on_datagram(&combined, client, upstream)
            .send_upstream
            .is_empty());
        assert!(engine
            .on_datagram(&split_combined(&combined)[1], client, upstream)
            .send_upstream
            .is_empty());
        let ordinary =
            split_combined(&build_login_combined("demo", "ordinary", key).unwrap()).remove(1);
        assert_eq!(
            engine
                .on_datagram(&ordinary, client, upstream)
                .send_upstream,
            [ordinary]
        );
    }

    #[test]
    fn unsupported_direct_transport_is_refused() {
        let mut engine = LoginProxyEngine::new(Default::default(), Default::default());
        let client = "127.0.0.1:51000".parse().unwrap();
        let upstream = "127.0.0.1:6001".parse().unwrap();
        reserve_demo(&engine.requests).unwrap();
        engine.on_datagram(&protocol::build_session_request(), client, upstream);
        let mut response = protocol::build_session_response();
        response[11] = 1;
        assert!(engine
            .on_datagram(&response, upstream, upstream)
            .send_client
            .is_empty());
        let fragment = (protocol::TransportOp::Fragment as u16).to_be_bytes();
        assert!(engine
            .on_datagram(&fragment, client, upstream)
            .send_upstream
            .is_empty());
    }

    #[test]
    fn standalone_sso_never_falls_back_to_a_placeholder() {
        let config = ProxyRuntimeConfig::default();
        let key = config.des_key_iv;
        let mut engine = LoginProxyEngine::new(config, Default::default());
        let combined = build_login_combined("demo", "MA1-0123456789ab", key).unwrap();
        let login = protocol::LoginPacket::parse(&combined, key).unwrap();
        let packet = split_combined(&combined).remove(1);
        let pending = || SsoAuthPending {
            username: "demo".into(),
            packet: packet.clone(),
            original_packet: packet.clone(),
            login: login.clone(),
        };
        let encrypted = protocol::encrypt_login_credentials("demo", "fixture", key);
        for (user, error) in [
            (None, None),
            (Some("other"), None),
            (Some("demo"), Some("denied")),
        ] {
            let mut actions = ProxyActions::default();
            engine.complete_sso_auth(
                pending(),
                user.map(str::to_owned),
                Some(encrypted.clone()),
                error.map(str::to_owned),
                &mut actions,
            );
            assert!(actions.send_upstream.is_empty());
        }
        let mut actions = ProxyActions::default();
        engine.complete_sso_auth(
            pending(),
            Some("demo".into()),
            Some(encrypted),
            None,
            &mut actions,
        );
        assert_eq!(
            actions.send_upstream,
            [split_combined(&build_login_combined("demo", "fixture", key).unwrap()).remove(1)]
        );
    }

    #[test]
    fn only_ambiguous_targets_allow_manual_worlds() {
        assert_eq!(world_name(None, None), Err("choose-world"));
        assert_eq!(world_name(None, Some(World::Blue)), Ok(BLUE));
        assert_eq!(world_name(None, Some(World::Green)), Ok(GREEN));
        assert_eq!(world_name(Some(BLUE), None), Ok(BLUE));
        assert!(world_name(Some(GREEN), Some(World::Blue)).is_err());
    }

    #[test]
    fn one_use_bound_to_current_row_and_listener() {
        let local = ProxyLocalData::with_account("demo", "demo", "fixture");
        let mut router = CredentialRouter {
            proxy_only: false,
            skip_sso_accounts: &Default::default(),
            has_token: false,
            accounts: &local.accounts,
            characters: &local.characters,
            cached_names: &Default::default(),
        };
        let target = LoginTarget::LocalAccount {
            account: "demo".into(),
        };
        let plan = resolve(&target, "", &router).unwrap();
        let requests = Requests::default();
        let reserve = || requests.reserve(target.clone(), plan.clone());
        let marker = reserve().unwrap();
        assert!(is_marker(&marker));
        assert!(!is_marker("ordinary"));
        assert!(!is_marker("MA1-0123456789AB"));
        assert!(reserve().is_err());
        assert!(!Requests::default().accept(&marker, "demo", "", &router));
        assert!(requests.accept(&marker, "demo", "", &router));
        assert!(!requests.accept(&marker, "demo", "", &router));
        assert!(!requests.accept(&reserve().unwrap(), "wrong", "", &router));
        router.proxy_only = true;
        assert!(!requests.accept(&reserve().unwrap(), "demo", "", &router));
        let stale = reserve().unwrap();
        requests.0.lock().unwrap().pending.as_mut().unwrap().expires = Instant::now();
        assert!(requests.take(&stale).is_none());
    }
}
