//! Bidirectional EQ login UDP proxy engine.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use protocol::crc::{append_crc, strip_crc};
use protocol::soe::{parse_session_response, transport_opcode};
use protocol::{
    try_intercept_bad_password_combined, try_intercept_bad_password_packet, LoginPacket,
    ProxySessionState, RetryOutcome, SsoRetryNotice, SsoRetryState, TransportOp,
};
use proxy_core::decision::{CredentialDecision, CredentialRouter};
use secrecy::{ExposeSecret, SecretBox};
use tracing::{debug, error, info, warn};

use crate::config::{ProxyLocalData, ProxyRuntimeConfig};
use crate::upstream::is_upstream_peer;
use crate::websocket::SsoClient;

// The login socket waits for SSO. A reliable retransmission may already be
// queued when the answer arrives. Re-send only that exact datagram within
// this session and retire both buffers on ACK. Keep the sequence until close.
type Datagram = SecretBox<Vec<u8>>;

struct Delivery {
    peer: SocketAddr,
    sequence: u16,
    until: Instant,
    buffers: Option<(Datagram, Datagram)>,
}

impl Delivery {
    fn repeat(
        &mut self,
        peer: SocketAddr,
        packet: &[u8],
        now: Instant,
        actions: &mut ProxyActions,
    ) -> bool {
        if self.peer != peer
            || packet.len() < 6
            || protocol::login::app_opcode(&packet[4..]) != protocol::AppOp::Login as u16
            || self.sequence != protocol::get_sequence(packet, 0)
        {
            return false;
        }
        if now >= self.until {
            self.buffers = None;
        }
        if let Some((input, output)) = &self.buffers {
            if input.expose_secret().as_slice() == packet {
                actions.send_upstream.push(output.expose_secret().clone());
            }
        }
        true
    }

    fn observe(&mut self, packet: &[u8], now: Instant) {
        let acked = |p: &[u8]| {
            p.len() >= 4
                && transport_opcode(p) == TransportOp::Ack as u16
                && protocol::get_sequence(p, 0).wrapping_sub(self.sequence) < 0x8000
        };
        if self.until <= now
            || acked(packet)
            || (transport_opcode(packet) == TransportOp::Combined as u16
                && protocol::combined::split_combined(packet)
                    .iter()
                    .any(|part| acked(part)))
        {
            self.buffers = None;
        }
    }
}

pub struct LoginProxyEngine {
    delivery: Option<Delivery>,
    login_peer: Option<SocketAddr>,
    config: ProxyRuntimeConfig,
    local: ProxyLocalData,
    session: ProxySessionState,
    retry: SsoRetryState,
    client: Option<SocketAddr>,
    in_session: bool,
    last_recv: Instant,
    auth_in_flight: bool,
    sso: Option<SsoClient>,
    crc_bytes: u8,
    crc_key: u32,
}

impl LoginProxyEngine {
    pub fn new(config: ProxyRuntimeConfig, local: ProxyLocalData) -> Self {
        Self::with_sso(config, local, None)
    }

    pub fn with_sso(
        config: ProxyRuntimeConfig,
        local: ProxyLocalData,
        sso: Option<SsoClient>,
    ) -> Self {
        Self {
            delivery: None,
            login_peer: None,
            config,
            local,
            session: ProxySessionState::default(),
            retry: SsoRetryState::default(),
            client: None,
            in_session: false,
            last_recv: Instant::now(),
            auth_in_flight: false,
            sso,
            crc_bytes: 0,
            crc_key: 0,
        }
    }

    pub fn client_addr(&self) -> Option<SocketAddr> {
        self.client
    }

    pub fn set_local_data(&mut self, local: ProxyLocalData) {
        self.delivery = None;
        self.local = local;
    }

    pub fn set_sso_client(&mut self, sso: Option<SsoClient>) {
        self.delivery = None;
        self.sso = sso;
        self.auth_in_flight = false;
    }

    fn packet_uses_crc(data: &[u8]) -> bool {
        !matches!(
            transport_opcode(data),
            x if x == TransportOp::SessionRequest as u16
                || x == TransportOp::SessionResponse as u16
        )
    }

    fn strip_wire_crc<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        if self.crc_bytes == 0 || !Self::packet_uses_crc(data) {
            data
        } else {
            strip_crc(data, self.crc_bytes)
        }
    }

    /// Restore the negotiated SOE CRC after all packet rewrites are complete.
    pub fn finalize_actions(&self, actions: &mut ProxyActions) {
        if self.crc_bytes == 0 {
            return;
        }
        for packet in actions
            .send_client
            .iter_mut()
            .chain(actions.send_upstream.iter_mut())
        {
            if Self::packet_uses_crc(packet) {
                *packet = append_crc(packet, self.crc_key, self.crc_bytes);
            }
        }
    }

    fn session_free(&mut self) {
        self.delivery = None;
        self.login_peer = None;
        self.session.reset();
        self.retry.clear();
    }

    fn maybe_reset_session(&mut self, now: Instant) -> bool {
        let idle =
            now.duration_since(self.last_recv) > Duration::from_secs(self.config.idle_timeout_secs);
        if self.in_session && !idle {
            return false;
        }
        let new_connection = !self.in_session;
        self.session_free();
        new_connection
    }

    /// Handle a datagram received on the proxy socket.
    pub fn on_datagram(
        &mut self,
        data: &[u8],
        from: SocketAddr,
        upstream: SocketAddr,
    ) -> ProxyActions {
        let now = Instant::now();
        if is_upstream_peer(from, upstream) {
            let packet = self.strip_wire_crc(data);
            if let Some(delivery) = &mut self.delivery {
                delivery.observe(packet, now);
            }
            return self.handle_server_packet(packet, 0, packet.len());
        }

        // Python always updates client_addr on every non-upstream datagram.
        if self.client != Some(from) {
            if let Some(old) = self.client.replace(from) {
                info!(old = %old, new = %from, "EQ client address updated");
            } else {
                info!(%from, "EQ client connected");
            }
        }
        let connection_started = self.maybe_reset_session(now);
        let packet = self.strip_wire_crc(data);
        let mut actions = self.handle_client_packet(packet, from, now);
        actions.connection_started |= connection_started;
        actions
    }

    fn handle_client_packet(
        &mut self,
        data: &[u8],
        from: SocketAddr,
        now: Instant,
    ) -> ProxyActions {
        self.client = Some(from);
        let mut actions = ProxyActions::default();
        let mut outbound = data.to_vec();
        let opcode = transport_opcode(&outbound);
        debug!(%from, len = data.len(), opcode = %opcode_name(opcode), "client packet");

        if opcode == TransportOp::Combined as u16 {
            self.session.adjust_combined(&mut outbound);
            if let Some(login) = LoginPacket::parse(&outbound, self.config.des_key_iv) {
                outbound = self.rewrite_client_login(outbound, &login, &mut actions);
            }
        } else if opcode == TransportOp::SessionDisconnect as u16 {
            self.in_session = false;
            self.session_free();
            actions.client_disconnected = true;
            actions.connection_completed = true;
        } else if opcode == TransportOp::Ack as u16 {
            self.session.adjust_ack(&mut outbound, 0);
        } else if opcode == TransportOp::Packet as u16 {
            let local_peer = from.ip().is_loopback() && self.login_peer == Some(from);
            if local_peer
                && self
                    .delivery
                    .as_mut()
                    .is_some_and(|sent| sent.repeat(from, data, now, &mut actions))
            {
                return actions;
            }
            self.session.adjust_client_packet(&mut outbound, 0);
            if local_peer {
                if let Some(login) = protocol::standalone::parse(&outbound, self.config.des_key_iv)
                {
                    outbound = self.rewrite_client_login(outbound, &login, &mut actions);
                }
            }
        }

        self.last_recv = now;
        if actions.sso_pending.is_none() && !outbound.is_empty() {
            actions.send_upstream.push(outbound);
        }
        actions
    }

    /// Apply SSO auth result and queue the (possibly rewritten) login packet for upstream.
    pub fn complete_sso_auth(
        &mut self,
        pending: SsoAuthPending,
        real_user: Option<String>,
        encrypted: Option<Vec<u8>>,
        error: Option<String>,
        actions: &mut ProxyActions,
    ) {
        self.auth_in_flight = false;
        let username = pending.username.clone();
        let rejected = error.is_some();
        let mut outbound = pending.packet;

        if let Some(detail) = error {
            warn!(username = %username, %detail, "SSO login rejected");
            actions.login_method = Some("sso_rejected".into());
        } else if let (Some(real_user), Some(enc)) = (real_user, encrypted) {
            info!(username = %username, rewrite_as = %real_user, "SSO auth rewrite");
            match pending.login.splice_encrypted_credentials(&enc) {
                Ok(buf) => {
                    outbound = protocol::standalone::restore(&outbound, buf);
                    // A launcher has no typed password to fall back to.
                    if transport_opcode(&outbound) != TransportOp::Packet as u16
                        || pending.login.password() != "proxy"
                    {
                        self.retry.arm(pending.original_packet.clone());
                    }
                    actions.login_method = Some("sso".into());
                    actions.login_proxied =
                        Some((username.clone(), real_user.clone(), "sso".into()));
                }
                Err(e) => {
                    warn!(username = %username, "SSO credential splice failed: {e}");
                    actions.login_method = Some("sso_splice_failed".into());
                }
            }
        }

        if transport_opcode(&outbound) == TransportOp::Packet as u16 {
            if let Some(peer) = self.login_peer {
                self.delivery = Some(Delivery {
                    peer,
                    sequence: protocol::get_sequence(&outbound, 0),
                    until: Instant::now() + Duration::from_secs(15),
                    buffers: Some((
                        SecretBox::new(Box::new(pending.original_packet)),
                        SecretBox::new(Box::new(outbound.clone())),
                    )),
                });
            }
        }
        if !rejected {
            actions.sso_username = Some(username);
        }
        actions.send_upstream.push(outbound);
    }

    fn rewrite_client_login(
        &mut self,
        packet: Vec<u8>,
        login: &LoginPacket,
        actions: &mut ProxyActions,
    ) -> Vec<u8> {
        let cache = self
            .sso
            .as_ref()
            .map(|s| s.cache())
            .and_then(|c| c.try_read().ok().map(|g| g.clone()))
            .unwrap_or_default();
        let has_token = self
            .sso
            .as_ref()
            .is_some_and(|s| s.has_credentials() && s.is_connected());
        let router = CredentialRouter {
            proxy_only: self.config.proxy_only,
            skip_sso_accounts: &self.config.skip_sso_accounts,
            has_token,
            accounts: &self.local.accounts,
            characters: &self.local.characters,
            cached_names: &cache,
        };
        let decision = router.decide(login.username(), login.password(), None);
        info!(
            username = %login.username(),
            proxy_only = self.config.proxy_only,
            "login packet"
        );
        match decision {
            CredentialDecision::Passthrough if self.config.proxy_only => {
                info!(username = %login.username(), "credentials passthrough (proxy only)");
                actions.login_method = Some("proxy_only".into());
                let alias = login.username().to_owned();
                actions.login_proxied = Some((alias.clone(), alias, "proxy_only".into()));
                packet
            }
            CredentialDecision::SkipSsoPassthrough => {
                info!(username = %login.username(), "credentials passthrough (skip SSO list)");
                actions.login_method = Some("skip_sso".into());
                let alias = login.username().to_owned();
                actions.login_proxied = Some((alias.clone(), alias, "skip_sso".into()));
                packet
            }
            CredentialDecision::Passthrough => {
                info!(username = %login.username(), "credentials passthrough");
                actions.login_method = Some("passthrough".into());
                let alias = login.username().to_owned();
                actions.login_proxied = Some((alias.clone(), alias, "passthrough".into()));
                packet
            }
            CredentialDecision::LocalRewrite { username, password } => {
                info!(username = %login.username(), rewrite_as = %username, "local account rewrite");
                let alias = login.username().to_owned();
                let method = if self.local.characters.contains_name(&alias)
                    && alias.to_lowercase() != username.to_lowercase()
                {
                    "local_char"
                } else {
                    "local"
                };
                actions.login_method = Some(method.into());
                actions.login_proxied = Some((alias, username.clone(), method.into()));
                match login.rewrite_credentials(
                    &username,
                    password.expose_secret(),
                    self.config.des_key_iv,
                ) {
                    Ok(buf) => protocol::standalone::restore(&packet, buf),
                    Err(e) => {
                        warn!("credential rewrite failed: {e}");
                        packet
                    }
                }
            }
            CredentialDecision::SsoAuth { username } => {
                if self.auth_in_flight {
                    info!(username = %username, "SSO auth already in flight; dropping login packet");
                    actions.login_method = Some("sso_busy".into());
                    return Vec::new();
                }
                self.auth_in_flight = true;
                actions.login_method = Some("sso_pending".into());
                actions.sso_username = Some(username.clone());
                let original_packet = packet.clone();
                actions.sso_pending = Some(SsoAuthPending {
                    username,
                    packet,
                    original_packet,
                    login: login.clone(),
                });
                Vec::new()
            }
        }
    }

    fn handle_server_packet(&mut self, data: &[u8], start: usize, len: usize) -> ProxyActions {
        let mut actions = ProxyActions::default();
        let slice = &data[start..start + len];
        let opcode = transport_opcode(slice);

        if opcode != TransportOp::Fragment as u16 {
            debug!(len, opcode = %opcode_name(opcode), "server packet");
        }

        match opcode {
            x if x == TransportOp::SessionResponse as u16 => {
                if let Ok(response) = parse_session_response(data) {
                    self.crc_bytes = response.crc_bytes;
                    self.crc_key = response.encode_key;
                    info!(
                        crc_bytes = response.crc_bytes,
                        crc_key = response.encode_key,
                        max_packet_size = response.max_packet_size,
                        "login server session parameters"
                    );
                }
                info!("session established with login server");
                self.in_session = true;
                self.session_free();
                self.login_peer = self.client;
                actions.send_client.push(data.to_vec());
            }
            x if x == TransportOp::Combined as u16 => {
                if let Some(outcome) = try_intercept_bad_password_combined(
                    data,
                    start,
                    len,
                    &mut self.retry,
                    &mut self.session,
                    self.config.des_key_iv,
                ) {
                    if apply_sso_retry_outcome(outcome, &mut actions) {
                        return actions;
                    }
                }
                let mut buf = data.to_vec();
                let forward = self.session.recv_combined(&mut buf, start, Some(len));
                actions.send_client.push(forward);
            }
            x if x == TransportOp::Packet as u16 => {
                if let Some(outcome) = try_intercept_bad_password_packet(
                    data,
                    start,
                    len,
                    &mut self.retry,
                    &mut self.session,
                    self.config.des_key_iv,
                ) {
                    if apply_sso_retry_outcome(outcome, &mut actions) {
                        return actions;
                    }
                }
                let mut buf = data.to_vec();
                self.session.recv_packet(&mut buf, start, None);
                actions.send_client.push(slice_forward(buf, start, len));
            }
            x if x == TransportOp::Fragment as u16 => {
                if let Some(filtered) = self.session.recv_fragment(data, start, Some(len)) {
                    actions.send_client.push(filtered);
                }
            }
            x if x == TransportOp::Ack as u16 => {
                let mut buf = data.to_vec();
                self.session.adjust_server_ack(&mut buf, start);
                actions.send_client.push(slice_forward(buf, start, len));
            }
            _ => {
                actions
                    .send_client
                    .push(slice_forward(data.to_vec(), start, len));
            }
        }
        actions
    }
}

/// Forward `buf` to the client, slicing to the sub-range `[start, start + len)`
/// only when it is not already the whole buffer (avoids a copy for standalone
/// datagrams that were extracted from a Combined container).
fn slice_forward(buf: Vec<u8>, start: usize, len: usize) -> Vec<u8> {
    if start == 0 && len == buf.len() {
        buf
    } else {
        buf[start..start + len].to_vec()
    }
}

fn opcode_name(op: u16) -> &'static str {
    TransportOp::from_u16(op)
        .map(|t| t.name())
        .unwrap_or("unknown")
}

/// Apply SSO bad-password intercept. Returns ``true`` when the caller should stop processing.
fn apply_sso_retry_outcome(outcome: RetryOutcome, actions: &mut ProxyActions) -> bool {
    let RetryOutcome {
        forward_subs,
        server_messages,
        notice,
        ..
    } = outcome;

    if let Some(SsoRetryNotice::MissingOriginalLogin { server_seq }) = notice {
        error!(
            server_seq,
            "SSO bad-password detected but no original Login captured; cannot retry, forwarding instead"
        );
        return false;
    }

    if let Some(SsoRetryNotice::Retried { server_seq }) = notice {
        warn!(
            server_seq,
            "SSO password rejected by server; retrying with original client credentials"
        );
    }

    actions.send_client.extend(forward_subs);
    actions.send_upstream.extend(server_messages);
    actions.sso_retry_fired = true;
    true
}

/// Pending async SSO credential resolution.
#[derive(Debug, Clone)]
pub struct SsoAuthPending {
    pub username: String,
    pub packet: Vec<u8>,
    pub original_packet: Vec<u8>,
    pub login: LoginPacket,
}

/// Side effects produced by processing one datagram.
#[derive(Debug, Default)]
pub struct ProxyActions {
    pub send_client: Vec<Vec<u8>>,
    pub send_upstream: Vec<Vec<u8>>,
    pub client_disconnected: bool,
    pub login_method: Option<String>,
    pub login_proxied: Option<(String, String, String)>,
    pub sso_username: Option<String>,
    pub sso_retry_fired: bool,
    pub sso_pending: Option<SsoAuthPending>,
    pub connection_started: bool,
    pub connection_completed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::soe::{
        build_disconnect, build_keepalive, build_session_request, build_session_response,
    };

    #[test]
    fn titanium_keeps_the_ack_and_the_combined_wire_bytes() {
        use protocol::build_login_combined;
        let server = "127.0.0.1:5998".parse().unwrap();
        let peer = "127.0.0.1:4010".parse().unwrap();
        let config = ProxyRuntimeConfig::default();
        let key = config.des_key_iv;
        let mut engine = LoginProxyEngine::new(
            config,
            ProxyLocalData::with_account("row", "example", "sample"),
        );
        engine.on_datagram(&build_session_request(), peer, server);
        let mut response = build_session_response();
        response[10] = 2;
        engine.on_datagram(&response, server, server);
        // The ACK in the Titanium fixture acknowledges the server's first packet.
        let ready = append_crc(&protocol::wrap_app_packet(0, &[1, 0]), 1, 2);
        engine.on_datagram(&ready, server, server);
        let wire = |user: &str, word: &str| {
            append_crc(&build_login_combined(user, word, key).unwrap(), 1, 2)
        };
        for (original, expected) in [
            (wire("unknown", "typed"), wire("unknown", "typed")),
            (wire("row", "typed"), wire("example", "sample")),
        ] {
            let mut actions = engine.on_datagram(&original, peer, server);
            engine.finalize_actions(&mut actions);
            assert!(actions.send_upstream == [expected]);
        }
    }

    #[test]
    fn standalone_uses_the_same_local_route_only_for_the_connected_loopback_peer() {
        use protocol::{build_login_combined, combined::split_combined};
        let server = "127.0.0.1:5998".parse().unwrap();
        let config = ProxyRuntimeConfig::default();
        let key = config.des_key_iv;
        let local = ProxyLocalData::with_account("row", "fixture", "example");
        let mut engine = LoginProxyEngine::new(config, local);
        let login =
            |name, word| split_combined(&build_login_combined(name, word, key).unwrap()).remove(1);
        let original = login("row", "typed");
        for (addr, routed) in [("192.0.2.1:4000", false), ("127.0.0.1:4000", true)] {
            let peer = addr.parse().unwrap();
            engine.on_datagram(&build_session_request(), peer, server);
            engine.on_datagram(&build_session_response(), server, server);
            let sent = engine.on_datagram(&original, peer, server);
            let expected = if routed {
                login("fixture", "example")
            } else {
                original.clone()
            };
            assert!(sent.send_upstream == [expected]);
            for other in [
                login("unknown", "typed"),
                original[..6].to_vec(),
                protocol::wrap_app_packet(2, &[4, 0]),
            ] {
                let sent = engine.on_datagram(&other, peer, server);
                assert!(sent.send_upstream == [other]);
            }
        }
    }

    #[test]
    fn client_keepalive_forwards_upstream() {
        let upstream: SocketAddr = "127.0.0.1:6001".parse().unwrap();
        let client: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let mut engine =
            LoginProxyEngine::new(ProxyRuntimeConfig::default(), ProxyLocalData::default());
        let ka = build_keepalive().to_vec();
        let actions = engine.on_datagram(&ka, client, upstream);
        assert_eq!(actions.send_upstream.len(), 1);
        assert_eq!(actions.send_upstream[0], ka);
        assert!(actions.send_client.is_empty());
    }

    #[test]
    fn local_data_can_be_hot_swapped_without_resetting_session() {
        let mut engine =
            LoginProxyEngine::new(ProxyRuntimeConfig::default(), ProxyLocalData::default());
        engine.in_session = true;

        engine.set_local_data(ProxyLocalData::with_account("alias", "account", "secret"));

        assert!(engine.local.accounts.resolve("alias").is_some());
        assert!(engine.in_session);
    }

    #[test]
    fn session_request_forwards_and_response_returns_to_client() {
        let upstream: SocketAddr = "127.0.0.1:5998".parse().unwrap();
        let client: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let mut engine =
            LoginProxyEngine::new(ProxyRuntimeConfig::default(), ProxyLocalData::default());

        let req = build_session_request().to_vec();
        let client_actions = engine.on_datagram(&req, client, upstream);
        assert_eq!(client_actions.send_upstream, vec![req]);
        assert!(client_actions.send_client.is_empty());

        let resp = build_session_response();
        let server_actions = engine.on_datagram(&resp, upstream, upstream);
        assert_eq!(server_actions.send_client, vec![resp]);
        assert!(server_actions.send_upstream.is_empty());
    }

    #[test]
    fn negotiated_crc_is_stripped_before_processing_and_restored_afterward() {
        let upstream: SocketAddr = "127.0.0.1:5998".parse().unwrap();
        let client: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let mut engine =
            LoginProxyEngine::new(ProxyRuntimeConfig::default(), ProxyLocalData::default());
        let key = 0x1234_5678u32;
        let mut response = build_session_response();
        response[6..10].copy_from_slice(&key.to_be_bytes());
        response[10] = 2;
        engine.on_datagram(&response, upstream, upstream);

        let keepalive = build_keepalive().to_vec();
        let wire_packet = append_crc(&keepalive, key, 2);
        let mut actions = engine.on_datagram(&wire_packet, client, upstream);

        assert_eq!(actions.send_upstream, vec![keepalive]);
        engine.finalize_actions(&mut actions);
        assert_eq!(actions.send_upstream, vec![wire_packet]);
    }

    #[test]
    fn first_client_packet_counts_connection_started() {
        let upstream: SocketAddr = "127.0.0.1:5998".parse().unwrap();
        let client: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let mut engine =
            LoginProxyEngine::new(ProxyRuntimeConfig::default(), ProxyLocalData::default());
        let ka = build_keepalive().to_vec();
        let actions = engine.on_datagram(&ka, client, upstream);
        assert!(actions.connection_started);
        assert_eq!(actions.send_upstream.len(), 1);
    }

    #[test]
    fn session_disconnect_counts_connection_completed() {
        let upstream: SocketAddr = "127.0.0.1:5998".parse().unwrap();
        let client: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let mut engine =
            LoginProxyEngine::new(ProxyRuntimeConfig::default(), ProxyLocalData::default());
        engine.on_datagram(build_keepalive().as_ref(), client, upstream);
        let actions = engine.on_datagram(build_disconnect().as_ref(), client, upstream);
        assert!(actions.connection_completed);
        assert_eq!(actions.send_upstream.len(), 1);
    }

    #[test]
    fn short_seq_bearing_datagrams_do_not_panic() {
        let upstream: SocketAddr = "127.0.0.1:5998".parse().unwrap();
        let client: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let mut engine =
            LoginProxyEngine::new(ProxyRuntimeConfig::default(), ProxyLocalData::default());

        // 2-byte Ack, Packet, and Fragment opcodes are too short to carry a
        // sequence field; they must not panic the seq rewrite helpers.
        for opcode in [TransportOp::Ack, TransportOp::Packet, TransportOp::Fragment] {
            let short = (opcode as u16).to_be_bytes().to_vec();
            let client_actions = engine.on_datagram(&short, client, upstream);
            assert!(client_actions.send_client.is_empty());
            let server_actions = engine.on_datagram(&short, upstream, upstream);
            assert!(server_actions.send_upstream.is_empty());
        }
    }

    #[test]
    fn non_upstream_datagram_updates_client_address() {
        let upstream: SocketAddr = "127.0.0.1:5998".parse().unwrap();
        let client_a: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let client_b: SocketAddr = "127.0.0.1:50001".parse().unwrap();
        let mut engine =
            LoginProxyEngine::new(ProxyRuntimeConfig::default(), ProxyLocalData::default());
        let ka = build_keepalive().to_vec();

        engine.on_datagram(&ka, client_a, upstream);
        let actions = engine.on_datagram(&ka, client_b, upstream);
        assert_eq!(engine.client_addr(), Some(client_b));
        assert_eq!(actions.send_upstream.len(), 1);
    }
}
