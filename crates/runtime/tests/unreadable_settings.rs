//! The supervisor finds its files through the working directory, so this test
//! needs a process of its own.

use runtime::AppSupervisor;

#[test]
fn startup_never_saves_over_settings_it_cannot_read() {
    keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
    let dir = tempfile::tempdir().unwrap();
    std::env::set_current_dir(dir.path()).unwrap();
    // Startup finds EverQuest here, and notes the folder in settings it can read.
    std::fs::write("eqgame.exe", "").unwrap();
    let settings = "[DEFAULT]\nlisten_port = 6790\na line without a value\n";
    std::fs::write("proxyconfig.ini", settings).unwrap();

    let _started = AppSupervisor::new();

    assert_eq!(
        std::fs::read_to_string("proxyconfig.ini").unwrap(),
        settings
    );
    // Windows can't delete the working directory.
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
}
