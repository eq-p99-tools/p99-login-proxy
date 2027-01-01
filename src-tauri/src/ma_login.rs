//! MA owns instance selection. Never launch a second client as an error fallback.
use crate::{ma_location, state::AppState};
use proxy_core::ma_login::LoginTarget;
use runtime::ma_login::{Route, World};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

static ROUTING: Mutex<()> = Mutex::const_new(());
const UNSUPPORTED: &str = "This MA Client could not confirm support for proxy login. Update it in EQ Launcher and try again.";
const UNKNOWN: &str = "Couldn’t confirm the login request. Check MA Client before trying again.";
const BUSY: &str = "MA Client is already using this server or another session is still busy.";
const INVALID: &str =
    "MA Client couldn’t use this account, server or character. Check the roster and try again.";

fn command(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    if let Some(parent) = exe.parent() {
        cmd.current_dir(parent);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Never mix in another session's credentials, preset, script or login controls.
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("EQ_") || name.starts_with("P99_") {
            cmd.env_remove(key);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(target_os = "linux")]
    cmd.env("APPIMAGE_EXTRACT_AND_RUN", "1");
    #[cfg(target_os = "linux")]
    if std::env::var_os("APPIMAGE").is_some() {
        for k in ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "LD_LIBRARY_PATH"] {
            cmd.env_remove(k);
        }
    }
    cmd
}

fn wait(child: &mut Child, limit: Duration) -> Option<i32> {
    let start = Instant::now();
    loop {
        if let Some(exit) = child.try_wait().ok()? {
            return exit.code();
        }
        if start.elapsed() >= limit {
            return None;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn probe(exe: &Path) -> Result<(), &'static str> {
    let mut child = command(exe)
        .arg("--proxy-login-version")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| UNSUPPORTED)?;
    // Bound both process lifetime and stdout, even if a descendant keeps the pipe.
    let mut output = child.stdout.take().ok_or(UNSUPPORTED)?.take(3);
    let mut errors = child.stderr.take().ok_or(UNSUPPORTED)?;
    thread::spawn(move || {
        let _ = std::io::copy(&mut errors, &mut std::io::sink());
    });
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = tx.send(output.read_to_end(&mut bytes).is_ok() && bytes == b"1\n");
    });
    let seconds = if cfg!(target_os = "linux") { 15 } else { 5 };
    if wait(&mut child, Duration::from_secs(seconds)) != Some(0) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(UNSUPPORTED);
    }
    match rx.recv_timeout(Duration::from_secs(1)) {
        Ok(true) => Ok(()),
        _ => Err(UNSUPPORTED),
    }
}

fn accepted(code: Option<i32>) -> Result<(), &'static str> {
    match code {
        Some(0 | 10) => Ok(()),
        Some(20) => Err(BUSY),
        Some(22) => Err(INVALID),
        _ => Err(UNKNOWN),
    }
}

fn dispatch(exe: &Path, root: &Path, request: &Route) -> Result<(), &'static str> {
    let mut cmd = command(exe);
    cmd.arg("--proxy-login")
        .arg("--eq-dir")
        .arg(root)
        .env("EQ_LOGIN_HOST", "127.0.0.1")
        .env("EQ_LOGIN_PORT", request.port.to_string())
        .env("EQ_ACCOUNT", &request.login)
        .env("EQ_PASSWORD", &request.marker)
        .env("EQ_SERVER", request.server);
    if let Some(character) = &request.character {
        cmd.env("EQ_CHARACTER", character);
    }
    let mut child = cmd.spawn().map_err(|_| "Couldn’t start MA Client.")?;
    let code = wait(&mut child, Duration::from_secs(30));
    if code.is_none() {
        // Only the short-lived router is ours. A timeout must never close a game.
        thread::spawn(move || {
            let _ = child.wait();
        });
    }
    accepted(code)
}

fn installation(sup: &runtime::AppSupervisor) -> Result<PathBuf, &'static str> {
    if !sup.udp_listener_running() {
        return Err("Start the login proxy before using MA Client.");
    }
    sup.eq_directory()
        .filter(|p| p.is_absolute())
        .cloned()
        .ok_or("Choose an EverQuest folder in proxy settings first.")
}

#[tauri::command]
pub async fn launch_ma_login(
    state: tauri::State<'_, AppState>,
    target: LoginTarget,
    world: Option<World>,
) -> Result<(), String> {
    let _guard = ROUTING
        .try_lock()
        .map_err(|_| "A login is already starting.")?;
    let root = installation(&*state.supervisor.lock().await)?;
    let dir = root.clone();
    let exe = tokio::task::spawn_blocking(move || {
        let path = ma_location::resolve(&dir)?;
        probe(path.path())?;
        Ok::<_, String>(path)
    })
    .await
    .map_err(|_| UNSUPPORTED)??;
    let request = {
        let sup = state.supervisor.lock().await;
        if installation(&sup)? != root {
            return Err("The game folder changed. Select the row again.".into());
        }
        sup.ma_handoff(target, world)?
    };
    tokio::task::spawn_blocking(move || {
        if ma_location::resolve(&root)? != exe {
            return Err("MA Client changed. Select the row again.".into());
        }
        dispatch(exe.path(), &root, &request.route)?;
        request.accepted();
        Ok(())
    })
    .await
    .map_err(|_| UNKNOWN)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_and_route_an_account_or_character_through_a_real_child() {
        let temp = tempfile::tempdir().unwrap();
        let exe = temp
            .path()
            .join(format!("eq-client{}", std::env::consts::EXE_SUFFIX));
        let root = temp.path().join("Sample EQ");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("eqhost.txt"), "invalid address").unwrap();
        std::fs::write(root.join("eqhost.ini"), "invalid host").unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ma_router.rs");
        assert!(Command::new("rustc")
            .arg("--edition=2021")
            .arg(fixture)
            .arg("-o")
            .arg(&exe)
            .status()
            .unwrap()
            .success());
        let flag = temp.path().join("response");
        for unsupported in ["", "1", "1\r\n", "1\nextra", "2\n"] {
            std::fs::write(&flag, unsupported).unwrap();
            assert_eq!(probe(&exe), Err(UNSUPPORTED));
        }
        std::fs::write(&flag, "1\n").unwrap();
        probe(&exe).unwrap();
        let mut request = Route {
            port: 6123,
            login: "sample".into(),
            marker: "MA1-0123456789ab".into(),
            server: proxy_core::ma_login::GREEN,
            character: None,
        };
        dispatch(&exe, &root, &request).unwrap();
        request.character = Some("Sample".into());
        request.server = proxy_core::ma_login::BLUE;
        dispatch(&exe, &root, &request).unwrap();
        request.port = 6124;
        assert_eq!(dispatch(&exe, &root, &request), Err(BUSY));
        assert_eq!(
            std::fs::read_to_string(root.join("eqhost.txt")).unwrap(),
            "invalid address"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("eqhost.ini")).unwrap(),
            "invalid host"
        );
        assert_eq!(
            std::fs::read_to_string(temp.path().join("calls")).unwrap(),
            "GBB"
        );
    }

    #[test]
    fn only_explicit_acceptance_is_success() {
        assert_eq!(accepted(Some(0)), Ok(()));
        assert_eq!(accepted(Some(10)), Ok(()));
        assert_eq!(accepted(Some(20)), Err(BUSY));
        assert_eq!(accepted(Some(22)), Err(INVALID));
        for code in [None, Some(1), Some(21), Some(-1)] {
            assert_eq!(accepted(code), Err(UNKNOWN));
        }
    }
}
