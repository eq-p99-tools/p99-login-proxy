//! Start one fresh client for an explicit roster choice.
use crate::{ma_location, state::AppState};
use proxy_core::ma_login::LoginTarget;
use runtime::ma_login::{Route, World};
use std::{
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

static LAST_LAUNCH: Mutex<Option<Instant>> = Mutex::const_new(None);

fn too_soon(last: Option<Instant>, now: Instant) -> bool {
    last.is_some_and(|time| now.saturating_duration_since(time) < Duration::from_secs(3))
}

fn command(exe: &Path, root: &Path, route: &Route) -> Command {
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
    cmd.arg("--online")
        .arg("--eq-dir")
        .arg(root)
        .env("EQ_PROTOCOL", "p99")
        .env("EQ_LOGIN_HOST", "127.0.0.1")
        .env("EQ_LOGIN_PORT", route.port.to_string())
        .env("EQ_ACCOUNT", &route.login)
        .env("EQ_PASSWORD", "proxy")
        .env_remove("EQ_CHARACTER")
        .env("EQ_SERVER", route.server);
    if let Some(name) = &route.character {
        cmd.env("EQ_CHARACTER", name);
    }
    cmd
}

pub(crate) async fn launch(
    state: tauri::State<'_, AppState>,
    target: LoginTarget,
    world: Option<World>,
) -> Result<(), String> {
    let Ok(mut last) = LAST_LAUNCH.try_lock() else {
        return Ok(());
    };
    if too_soon(*last, Instant::now()) {
        return Ok(());
    }
    let (root, route) = {
        let sup = state.supervisor.lock().await;
        let root = sup
            .eq_directory()
            .filter(|p| p.is_absolute())
            .cloned()
            .ok_or("Choose an EverQuest folder in proxy settings first.")?;
        (root, sup.ma_route(target.clone(), world)?)
    };
    let folder = root.clone();
    let exe = tokio::task::spawn_blocking(move || ma_location::resolve(&folder))
        .await
        .map_err(|_| "Cannot locate MA Client.")??;
    // A roster refresh or listener restart can race disk access.
    {
        let sup = state.supervisor.lock().await;
        if sup.eq_directory() != Some(&root) || sup.ma_route(target, world)? != route {
            return Err("Proxy settings changed. Select the row again.".into());
        }
    }
    let mut child = command(exe.path(), &root, &route)
        .spawn()
        .map_err(|_| "Could not start MA Client.")?;
    *last = Some(Instant::now());
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn launch_uses_only_the_existing_online_options_and_a_placeholder() {
        for character in [None, Some("Example".to_string())] {
            let route = Route {
                owner: None,
                port: 6123,
                login: "row".into(),
                server: "World",
                character,
            };
            let cmd = command(Path::new("eq-client"), Path::new("Game folder"), &route);
            assert!(cmd
                .get_args()
                .eq(["--online", "--eq-dir", "Game folder"].map(OsStr::new)));
            let value = |name: &str| {
                cmd.get_envs()
                    .find(|(key, _)| *key == OsStr::new(name))
                    .and_then(|(_, v)| v)
                    .and_then(OsStr::to_str)
            };
            assert_eq!(value("EQ_LOGIN_HOST"), Some("127.0.0.1"));
            assert_eq!(value("EQ_LOGIN_PORT"), Some("6123"));
            assert_eq!(value("EQ_PROTOCOL"), Some("p99"));
            assert_eq!(value("EQ_ACCOUNT"), Some("row"));
            assert_eq!(value("EQ_SERVER"), Some("World"));
            assert_eq!(value("EQ_CHARACTER"), route.character.as_deref());
            assert!(value("EQ_PASSWORD") == Some("proxy"));
        }
    }

    #[test]
    fn ignore_a_second_double_click_for_three_seconds() {
        let now = Instant::now();
        assert!(!too_soon(None, now));
        assert!(too_soon(Some(now), now + Duration::from_secs(2)));
        assert!(!too_soon(Some(now), now + Duration::from_secs(3)));
    }
}
