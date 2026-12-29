//! Loopback integration test: client -> proxy -> fake upstream -> proxy -> client.

use std::time::Duration;

use protocol::soe::{
    build_keepalive, build_session_request, build_session_response, transport_opcode, TransportOp,
};
use runtime::{ProxyLocalData, ProxyRuntimeConfig};
use tokio::net::UdpSocket;
use tokio::time::timeout;

#[tokio::test]
async fn proxy_forwards_client_to_upstream_and_back() {
    let upstream_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_sock.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        let (len, peer) = upstream_sock.recv_from(&mut buf).await.unwrap();
        upstream_sock.send_to(&buf[..len], peer).await.unwrap();
    });

    let mut config = ProxyRuntimeConfig::loopback_test(upstream_addr.port(), 0);
    config.listen_port = 0;

    let cancel = tokio_util::sync::CancellationToken::new();
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
    let handle = runtime::udp::UdpProxyHandle::start(
        config,
        ProxyLocalData::default(),
        cancel.child_token(),
        event_tx,
        None,
        None,
    )
    .await
    .expect("start proxy");

    let proxy_addr = handle.listen_addr;
    let client_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let ka = build_keepalive().to_vec();
    client_sock.send_to(&ka, proxy_addr).await.unwrap();

    let mut buf = [0u8; 512];
    let recv = timeout(Duration::from_secs(2), client_sock.recv_from(&mut buf))
        .await
        .expect("timed out waiting for echo")
        .expect("recv failed");

    assert_eq!(recv.0, ka.len());
    assert_eq!(&buf[..recv.0], &ka);

    handle.stop().await;
    upstream_task.await.unwrap();
}

#[tokio::test]
async fn proxy_relays_session_handshake() {
    let upstream_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_sock.local_addr().unwrap();
    let upstream_task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        let (len, peer) = upstream_sock.recv_from(&mut buf).await.unwrap();
        assert_eq!(
            transport_opcode(&buf[..len]),
            TransportOp::SessionRequest as u16,
            "proxy should forward SessionRequest upstream"
        );
        let resp = build_session_response();
        upstream_sock.send_to(&resp, peer).await.unwrap();
    });

    let mut config = ProxyRuntimeConfig::loopback_test(upstream_addr.port(), 0);
    config.listen_port = 0;

    let cancel = tokio_util::sync::CancellationToken::new();
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
    let handle = runtime::udp::UdpProxyHandle::start(
        config,
        ProxyLocalData::default(),
        cancel.child_token(),
        event_tx,
        None,
        None,
    )
    .await
    .expect("start proxy");

    let proxy_addr = handle.listen_addr;
    let client_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let req = build_session_request().to_vec();
    client_sock.send_to(&req, proxy_addr).await.unwrap();

    let mut buf = [0u8; 512];
    let recv = timeout(Duration::from_secs(2), client_sock.recv_from(&mut buf))
        .await
        .expect("timed out waiting for SessionResponse")
        .expect("recv failed");

    assert_eq!(
        transport_opcode(&buf[..recv.0]),
        TransportOp::SessionResponse as u16
    );

    handle.stop().await;
    upstream_task.await.unwrap();
}

#[tokio::test]
async fn only_the_login_server_is_heard() {
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let config = ProxyRuntimeConfig::loopback_test(server.local_addr().unwrap().port(), 0);
    let cancel = tokio_util::sync::CancellationToken::new();
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
    let local = ProxyLocalData::default();
    let handle = runtime::udp::UdpProxyHandle::start(config, local, cancel, event_tx, None, None)
        .await
        .expect("start proxy");

    let eq = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let request = build_session_request();
    eq.send_to(&request, handle.listen_addr).await.unwrap();
    let mut buf = [0u8; 512];
    let (_, proxy) = server.recv_from(&mut buf).await.unwrap();

    let stranger = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    stranger.send_to(&request, proxy).await.unwrap();
    server
        .send_to(&build_session_response(), proxy)
        .await
        .unwrap();
    let answer = timeout(Duration::from_secs(2), eq.recv(&mut buf))
        .await
        .expect("EQ still gets the server's answer")
        .unwrap();
    assert_eq!(
        transport_opcode(&buf[..answer]),
        TransportOp::SessionResponse as u16
    );
    assert!(
        server.try_recv(&mut buf).is_err(),
        "nothing went to the server"
    );

    handle.stop().await;
}

#[tokio::test]
async fn proxy_starts_and_stops_while_the_login_server_is_unreachable() {
    let mut config = ProxyRuntimeConfig::loopback_test(5998, 0);
    config.upstream_host = "login.invalid".into();
    config.listen_port = 0;

    let cancel = tokio_util::sync::CancellationToken::new();
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
    let handle = runtime::udp::UdpProxyHandle::start(
        config,
        ProxyLocalData::default(),
        cancel.child_token(),
        event_tx,
        None,
        None,
    )
    .await
    .expect("start proxy");

    assert_ne!(handle.listen_addr.port(), 0);
    timeout(Duration::from_secs(2), handle.stop())
        .await
        .expect("stopping must not wait for the login server");
}

#[tokio::test]
async fn proxy_reports_unreachable_login_server_and_clears_it_on_success() {
    let (snapshot_tx, snapshot_rx) = runtime::status::snapshot_channel();
    let mut bad = ProxyRuntimeConfig::loopback_test(5998, 0);
    bad.upstream_host = "login.invalid".into();
    let cancel = tokio_util::sync::CancellationToken::new();
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
    let bad_handle = runtime::udp::UdpProxyHandle::start(
        bad,
        ProxyLocalData::default(),
        cancel.child_token(),
        event_tx,
        Some(snapshot_tx.clone()),
        None,
    )
    .await
    .expect("start proxy");

    timeout(Duration::from_secs(5), async {
        loop {
            if snapshot_rx.borrow().bootstrap.upstream_error.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("upstream failure should be shown");
    let error = snapshot_rx
        .borrow()
        .bootstrap
        .upstream_error
        .clone()
        .unwrap();
    assert!(error.contains("login.invalid"), "{error}");
    assert!(!snapshot_rx.borrow().bootstrap.upstream_ready);
    bad_handle.stop().await;

    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let good = ProxyRuntimeConfig::loopback_test(server.local_addr().unwrap().port(), 0);
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
    let good_handle = runtime::udp::UdpProxyHandle::start(
        good,
        ProxyLocalData::default(),
        cancel.child_token(),
        event_tx,
        Some(snapshot_tx),
        None,
    )
    .await
    .expect("start proxy");
    timeout(Duration::from_secs(5), async {
        loop {
            if snapshot_rx.borrow().bootstrap.upstream_error.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("upstream error should clear once the login server resolves");
    assert!(snapshot_rx.borrow().bootstrap.upstream_ready);
    good_handle.stop().await;
}
