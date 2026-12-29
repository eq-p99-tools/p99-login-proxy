use proxy_core::model::{BootstrapState, ProxyLifecycle, WsConnectionState};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::events::ProxyStatus;
use crate::proxy_stats::ProxyStatsView;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuntimeSnapshot {
    pub bootstrap: BootstrapState,
    pub proxy: ProxyStatus,
    pub stats: ProxyStatsView,
}
pub type SnapshotTx = watch::Sender<RuntimeSnapshot>;
pub type SnapshotRx = watch::Receiver<RuntimeSnapshot>;

pub fn snapshot_channel() -> (SnapshotTx, SnapshotRx) {
    watch::channel(RuntimeSnapshot::default())
}

pub fn set_lifecycle(snapshot: &mut RuntimeSnapshot, lifecycle: ProxyLifecycle) {
    snapshot.bootstrap.proxy_lifecycle = lifecycle;
    snapshot.proxy.lifecycle = lifecycle;
    if lifecycle != ProxyLifecycle::Running {
        snapshot.bootstrap.upstream_error = None;
        snapshot.bootstrap.upstream_ready = false;
    }
}

pub fn set_ws_state(snapshot: &mut RuntimeSnapshot, state: WsConnectionState) {
    snapshot.bootstrap.ws_state = state;
    if state != WsConnectionState::AuthFailed {
        snapshot.bootstrap.ws_error = None;
    }
}

pub fn set_ws_error(snapshot: &mut RuntimeSnapshot, detail: Option<String>) {
    snapshot.bootstrap.ws_error = detail;
}

pub fn set_upstream_error(snapshot: &mut RuntimeSnapshot, detail: Option<String>) {
    let ready = detail.is_none();
    snapshot.bootstrap.upstream_error = detail;
    snapshot.bootstrap.upstream_ready = ready;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ws_error_survives_a_disconnect_and_clears_when_connected() {
        let mut snap = RuntimeSnapshot::default();
        set_ws_state(&mut snap, WsConnectionState::Disconnected);
        set_ws_error(&mut snap, Some("connection refused".into()));
        assert_eq!(
            snap.bootstrap.ws_error.as_deref(),
            Some("connection refused")
        );
        set_ws_state(&mut snap, WsConnectionState::Connected);
        assert_eq!(snap.bootstrap.ws_error, None);
    }

    #[test]
    fn upstream_error_clears_when_proxy_stops() {
        let mut snap = RuntimeSnapshot::default();
        set_lifecycle(&mut snap, ProxyLifecycle::Running);
        set_upstream_error(&mut snap, Some("could not resolve upstream".into()));
        assert!(snap.bootstrap.upstream_error.is_some());
        assert!(!snap.bootstrap.upstream_ready);
        set_upstream_error(&mut snap, None);
        assert!(snap.bootstrap.upstream_error.is_none());
        assert!(snap.bootstrap.upstream_ready);
        set_lifecycle(&mut snap, ProxyLifecycle::Stopped);
        assert_eq!(snap.bootstrap.upstream_error, None);
        assert!(!snap.bootstrap.upstream_ready);
    }
}
