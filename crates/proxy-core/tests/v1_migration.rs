use std::path::PathBuf;

use proxy_core::{
    discover_and_persist_eq_directory, list_sso_backend_options, load_local_accounts,
    load_local_characters, parse_proxyconfig_ini, resolve_sso_api_url, resolve_sso_ca_bundle,
    write_proxyconfig_ini, ConfigFileV1, SsoCaBundleMode,
};
use tempfile::TempDir;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("v1_portable")
}

#[test]
fn legacy_wildcard_bind_requires_explicit_opt_in() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("proxyconfig.ini");
    std::fs::write(
        &path,
        "[DEFAULT]\nlisten_host = 0.0.0.0\nallow_non_loopback = True\n",
    )
    .unwrap();
    let cfg = parse_proxyconfig_ini(&path).unwrap();
    assert_eq!(cfg.listen_host, "0.0.0.0");
    assert!(cfg.allow_non_loopback);
}

#[test]
fn loads_v1_portable_fixture_ini() {
    let ini_path = fixture_dir().join("proxyconfig.ini");
    let cfg = parse_proxyconfig_ini(&ini_path).expect("fixture INI should parse");

    assert_eq!(cfg.listen_port, 6790);
    assert_eq!(cfg.listen_host, "127.0.0.1");
    assert!(!cfg.allow_non_loopback);
    assert_eq!(cfg.sso_backend, "Localhost");
    assert_eq!(cfg.sso_api_url.as_deref(), Some("http://localhost:5998"));
    assert_eq!(cfg.login_timeout_secs, 12);
    assert!(cfg.prerelease_updates);
    assert_eq!(cfg.encryption_key, [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(cfg.encryption_iv, [8, 7, 6, 5, 4, 3, 2, 1]);
    assert_eq!(cfg.skip_sso_accounts, "foo, bar");
    assert_eq!(cfg.theme_mode, "dark");
    assert_eq!(cfg.sso_ca_bundle, "True");
    assert!(cfg
        .eq_directory
        .as_ref()
        .is_none_or(|value| value.trim().is_empty()));
    assert_eq!(
        cfg.api_tokens.get("Good Guys").map(String::as_str),
        Some("token_legacy_gg")
    );
    assert_eq!(
        cfg.sso_backends.get("Custom Backend").map(String::as_str),
        Some("https://custom.example.com")
    );
}

#[test]
fn fixture_csvs_load_in_python_format() {
    let dir = fixture_dir();
    let accounts = load_local_accounts(&dir.join("local_accounts.csv")).unwrap();
    assert!(accounts.resolve("main").is_some());
    assert!(accounts.resolve("alias1").is_some());

    let characters = load_local_characters(&dir.join("local_characters.csv")).unwrap();
    let mut names: Vec<_> = characters
        .list()
        .into_iter()
        .map(|character| character.name)
        .collect();
    names.sort();
    assert_eq!(names, vec!["Alice".to_string(), "Bob".to_string()]);
}

#[test]
fn fixture_round_trip_preserves_unknown_ini_content() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("proxyconfig.ini");
    std::fs::copy(fixture_dir().join("proxyconfig.ini"), &path).unwrap();

    let mut cfg = parse_proxyconfig_ini(&path).unwrap();
    cfg.listen_port = 6800;
    write_proxyconfig_ini(&path, &cfg).unwrap();

    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("custom_legacy_setting = keep_me"));
    assert!(written.contains("[sso_backends]"));
    assert!(written.contains("listen_port = 6800"));

    let round_trip = parse_proxyconfig_ini(&path).unwrap();
    assert_eq!(round_trip.listen_port, 6800);
    assert_eq!(
        round_trip
            .sso_backends
            .get("Custom Backend")
            .map(String::as_str),
        Some("https://custom.example.com")
    );
}

#[test]
fn settings_in_the_windows_encoding_survive_a_save() {
    // Up to 1.3, v1 wrote its files in the Windows encoding.
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("proxyconfig.ini");
    std::fs::write(
        &path,
        b"[DEFAULT]\r\neq_directory = C:\\Jos\xe9\\EverQuest\r\n\r\n[api_tokens]\r\nKingdom = token\r\n",
    )
    .unwrap();

    let mut cfg = parse_proxyconfig_ini(&path).unwrap();
    assert_eq!(cfg.eq_directory.as_deref(), Some(r"C:\José\EverQuest"));
    cfg.listen_port = 6800;
    write_proxyconfig_ini(&path, &cfg).unwrap();

    let saved = parse_proxyconfig_ini(&path).unwrap();
    assert_eq!(saved.listen_port, 6800);
    assert_eq!(saved.eq_directory, cfg.eq_directory);
    assert_eq!(saved.api_tokens, cfg.api_tokens);
    assert_eq!(saved.api_tokens["Kingdom"], "token");
}

#[test]
fn settings_with_a_byte_order_mark_survive_a_save() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("proxyconfig.ini");
    std::fs::write(&path, "\u{feff}[DEFAULT]\nlisten_port = 6790\n").unwrap();

    let cfg = parse_proxyconfig_ini(&path).unwrap();
    write_proxyconfig_ini(&path, &cfg).unwrap();

    assert_eq!(parse_proxyconfig_ini(&path).unwrap().listen_port, 6790);
}

#[cfg(unix)]
#[test]
fn a_save_never_replaces_settings_it_cannot_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("proxyconfig.ini");
    std::fs::write(&path, "[DEFAULT]\nlisten_port = 6790\nmine = kept\n").unwrap();
    let allow = |mode| {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    };

    allow(0o200);
    // Root reads it all the same, and saves without losing anything.
    let _ = write_proxyconfig_ini(&path, &ConfigFileV1::default());
    allow(0o600);

    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("mine = kept"));
}

#[test]
fn accounts_load_from_the_files_v1_accepted() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("local_accounts.csv");
    // v1's Windows encoding, a line that is no account, and one without aliases
    std::fs::write(
        &path,
        b"name,password,aliases\n# mine\nmain,secret,c\x9cur\nbob,hunter2\n",
    )
    .unwrap();
    let mut accounts = load_local_accounts(&path).unwrap().rows_for_csv();
    accounts.sort();
    let account = |name: &str, password: &str, aliases: &[&str]| {
        let aliases = aliases.iter().map(ToString::to_string).collect();
        (name.to_string(), password.to_string(), aliases)
    };
    assert_eq!(
        accounts,
        [
            account("bob", "hunter2", &[]),
            account("main", "secret", &["cœur"])
        ]
    );
}

#[test]
fn custom_backend_resolves_api_url_and_dropdown() {
    let ini_path = fixture_dir().join("proxyconfig.ini");
    let mut cfg = parse_proxyconfig_ini(&ini_path).unwrap();
    cfg.sso_backend = "Custom Backend".to_string();
    cfg.sso_api_url = None;

    assert_eq!(
        resolve_sso_api_url(&cfg),
        "https://custom.example.com".to_string()
    );
    let options = list_sso_backend_options(&cfg);
    assert!(options
        .iter()
        .any(|(name, url)| name == "Custom Backend" && url == "https://custom.example.com"));
}

#[test]
fn discovers_eq_directory_when_blank_and_persists() {
    let dir = TempDir::new().unwrap();
    let eq_dir = dir.path().join("EverQuest");
    std::fs::create_dir(&eq_dir).unwrap();
    std::fs::write(eq_dir.join("eqgame.exe"), b"stub").unwrap();

    let config_path = dir.path().join("proxyconfig.ini");
    std::fs::write(&config_path, "[DEFAULT]\neq_directory = \n").unwrap();

    let mut file = ConfigFileV1::default();
    std::env::set_current_dir(&eq_dir).unwrap();
    let discovered = discover_and_persist_eq_directory(&mut file, &config_path).unwrap();
    // macOS maps `/var` to `/private/var`, so cwd discovery can return the
    // canonical temp path while TempDir still reports the unresolved one.
    assert_eq!(
        discovered.canonicalize().unwrap(),
        eq_dir.canonicalize().unwrap()
    );
    let persisted_dir = PathBuf::from(file.eq_directory.as_deref().unwrap());
    assert_eq!(
        persisted_dir.canonicalize().unwrap(),
        eq_dir.canonicalize().unwrap()
    );

    let persisted = std::fs::read_to_string(&config_path).unwrap();
    assert!(persisted.contains("eq_directory"));
}

#[test]
fn resolves_ca_bundle_modes() {
    assert_eq!(
        resolve_sso_ca_bundle("True").unwrap(),
        SsoCaBundleMode::WebpkiRoots
    );
    assert_eq!(
        resolve_sso_ca_bundle("system").unwrap(),
        SsoCaBundleMode::System
    );
    assert!(resolve_sso_ca_bundle("/missing/custom.pem").is_err());
}
