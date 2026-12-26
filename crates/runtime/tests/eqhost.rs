//! The supervisor finds its files through the working directory, so this test
//! needs a process of its own.

use proxy_core::{save_config_file, ConfigFileV1, ProxyMode};
use runtime::AppSupervisor;
use tokio::net::UdpSocket;

#[tokio::test]
async fn eqhost_leads_to_the_proxy_only_in_its_folder_and_while_it_runs() {
    keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
    let dir = tempfile::tempdir().unwrap();
    std::env::set_current_dir(dir.path()).unwrap();
    let direct = "[LoginServer]\nHost=login.eqemulator.net:5998\n";
    let folders = ["first", "second"].map(|name| dir.path().join(name));
    for folder in &folders {
        std::fs::create_dir(folder).unwrap();
        std::fs::write(folder.join("eqhost.txt"), direct).unwrap();
        std::fs::write(folder.join("eqgame.exe"), "").unwrap();
    }
    let through_proxy = || {
        folders
            .each_ref()
            .map(|folder| std::fs::read_to_string(folder.join("eqhost.txt")).unwrap() != direct)
    };

    let old = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let taken = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut file = ConfigFileV1 {
        eq_directory: Some(folders[0].display().to_string()),
        listen_port: old.local_addr().unwrap().port(),
        upstream_host: "127.0.0.1".into(),
        // Without a token for this name, nothing connects to an SSO service.
        sso_backend: "eqhost test".into(),
        ..Default::default()
    };
    file.sso_backends
        .insert(file.sso_backend.clone(), "http://127.0.0.1:9".into());
    save_config_file("proxyconfig.ini".as_ref(), &file).unwrap();
    drop(old);

    let (mut supervisor, _snapshots, _events) = AppSupervisor::new();
    let path = folders[0].join("eqhost.txt");
    let invalid = b"[LoginServer]\nHost=private-value\xff\n";
    std::fs::write(&path, invalid).unwrap();
    supervisor
        .set_proxy_mode_selection(ProxyMode::EnabledProxyOnly)
        .await
        .unwrap();
    let warning = |state: &AppSupervisor| {
        let snapshot = serde_json::to_value(state.runtime_state().bootstrap).unwrap();
        assert!(snapshot["startup_error"].is_null());
        snapshot["eqhost_warning"].as_str().map(str::to_owned)
    };
    assert!(supervisor.udp_listener_running());
    let message = warning(&supervisor).expect("unreadable host settings need a warning");
    assert!(message.contains("UTF-8"));
    assert!(!message.contains("private-value"));
    assert_eq!(std::fs::read(&path).unwrap(), invalid);

    // A refresh keeps the same warning, but a new failure gets a new identity.
    let warning_id = |state: &AppSupervisor| {
        serde_json::to_value(state.runtime_state().bootstrap).unwrap()["eqhost_warning_id"]
            .as_u64()
            .expect("a failed switch needs a warning id")
    };
    let first = warning_id(&supervisor);
    supervisor.touch_snapshot();
    assert_eq!(warning_id(&supervisor), first);
    let other = folders[1].join("eqhost.txt");
    std::fs::write(&other, invalid).unwrap();
    supervisor.set_eq_directory(Some(folders[1].clone()));
    assert_eq!(warning(&supervisor), Some(message));
    assert_ne!(warning_id(&supervisor), first);
    assert_eq!(std::fs::read(&other).unwrap(), invalid);
    assert!(supervisor.udp_listener_running());
    std::fs::write(&other, direct).unwrap();

    // Refuse a real write, even on a system that can ignore read-only bits.
    std::fs::write(&path, direct).unwrap();
    let blocked = path.with_extension("txt.tmp");
    std::fs::create_dir(&blocked).unwrap();
    supervisor.set_eq_directory(Some(folders[0].clone()));
    let message = warning(&supervisor).expect("a failed write needs a warning");
    assert!(message.contains("write"));
    assert!(!message.contains("UTF-8"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), direct);
    assert!(supervisor.udp_listener_running());
    std::fs::remove_dir(&blocked).unwrap();
    supervisor.set_eq_directory(Some(folders[0].clone()));
    assert_eq!(warning(&supervisor), None);
    assert_eq!(through_proxy(), [true, false]);

    // A fresh start with readable settings still switches automatically.
    supervisor.stop_proxy().await;
    assert_eq!(through_proxy(), [false, false]);
    supervisor.start_proxy().await.unwrap();
    assert_eq!(warning(&supervisor), None);
    assert_eq!(through_proxy(), [true, false]);

    supervisor.set_eq_directory(Some(folders[1].clone()));
    assert_eq!(through_proxy(), [false, true]);

    let port = taken.local_addr().unwrap().port();
    assert!(supervisor.update_listen_port(port).await.is_err());
    assert_eq!(through_proxy(), [false, false]);

    // Mixed files are not the standard enabled state, but a stop must
    // still remove this listener without losing the user's new server.
    drop(taken);
    supervisor.start_proxy().await.unwrap();
    // The failed rebind reloaded the directory from the saved config.
    supervisor.set_eq_directory(Some(folders[1].clone()));
    let path = folders[1].join("eqhost.txt");
    assert_eq!(supervisor.eq_directory(), Some(&folders[1]));
    assert_eq!(supervisor.proxy_config().listen_port, port);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("[LoginServer]\nHost=127.0.0.1:{port}\n")
    );
    assert!(folders[1].join("eqhost.txt.bak").is_file());
    let edited =
        format!("[LoginServer]\r\nHost=localhost:{port}\r\n# new\r\nHost=direct.example:6001");
    std::fs::write(&path, edited).unwrap();
    supervisor.stop_proxy().await;
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "[LoginServer]\r\n# new\r\nHost=direct.example:6001"
    );
    assert!(!folders[1].join("eqhost.txt.bak").exists());

    std::fs::write(&path, invalid).unwrap();
    supervisor.start_proxy().await.unwrap();
    assert!(warning(&supervisor).is_some());
    supervisor.stop_proxy().await;
    assert_eq!(warning(&supervisor), None);

    // Windows can't delete the working directory.
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
}
