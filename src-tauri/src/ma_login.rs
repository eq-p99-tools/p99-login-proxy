//! Start one fresh client for an explicit roster choice.
use crate::{ma_location, state::AppState};
use proxy_core::ma_login::LoginTarget;
use runtime::ma_login::{Route, World};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, Mutex};

static LAST_LAUNCH: Mutex<Option<Instant>> = Mutex::const_new(None);

fn too_soon(last: Option<Instant>, now: Instant) -> bool {
    last.is_some_and(|time| now.saturating_duration_since(time) < Duration::from_secs(3))
}

fn command(exe: &Path, root: &Path, route: &Route) -> Command {
    let mut cmd = Command::new(exe);
    // EQ Launcher finds a client that uses an installation by its working
    // directory, and leaves the game files alone while one runs.
    cmd.current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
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
        // Leave the proxy's job, as the EverQuest launch does: a client that
        // stays in it can end with the proxy.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB);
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
        (
            sup.eq_directory().cloned(),
            sup.ma_route(target.clone(), world),
        )
    };
    // A removal since the last refresh also takes precedence over a world prompt.
    let (root, exe) = ma_location::find(root).await.ok_or("ma-unavailable")?;
    let route = route?;
    // A roster refresh or listener restart can race disk access.
    {
        let sup = state.supervisor.lock().await;
        if sup.eq_directory() != Some(&root) || sup.ma_route(target, world)? != route {
            return Err("Proxy settings changed. Select the row again.".into());
        }
    }
    let child = start(command(&exe, &root, &route))?;
    *last = Some(Instant::now());
    drop(last);
    check_start(child).await
}

fn spawn_error(error: std::io::Error) -> String {
    // Only the system message or error kind is safe to show. Custom error
    // text can include the executable path or other launch details.
    let reason = match error.raw_os_error() {
        Some(code) => std::io::Error::from_raw_os_error(code),
        None => std::io::Error::from(error.kind()),
    };
    format!("Could not start MA Client: {reason}")
}

fn start(mut cmd: Command) -> Result<(Child, File), String> {
    // The client can outlive the proxy. An anonymous file stays writable until
    // its last handle closes, even when the proxy exits first.
    let diagnostics =
        tempfile::tempfile().map_err(|_| "Cannot create MA Client diagnostic file.")?;
    let writer = diagnostics
        .try_clone()
        .map_err(|_| "Cannot redirect MA Client errors.")?;
    let child = cmd.stderr(writer).spawn().map_err(spawn_error)?;
    Ok((child, diagnostics))
}

fn last_diagnostic(mut file: File) -> Option<String> {
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(4096))).ok()?;
    let mut tail = Vec::new();
    file.take(4096).read_to_end(&mut tail).ok()?;
    String::from_utf8_lossy(&tail)
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("note: run with `RUST_BACKTRACE=1`"))
        .map(str::to_owned)
}

async fn check_start((mut child, diagnostics): (Child, File)) -> Result<(), String> {
    let (send, receive) = oneshot::channel();
    thread::spawn(move || {
        if child.wait().is_ok_and(|status| !status.success()) && !send.is_closed() {
            let reason = last_diagnostic(diagnostics)
                .unwrap_or_else(|| "MA Client exited during startup.".into());
            let _ = send.send(reason);
        }
    });
    match tokio::time::timeout(Duration::from_secs(3), receive).await {
        Ok(Ok(reason)) => Err(reason),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn spawn_failure_shows_the_system_reason_without_launch_details() {
        use std::io::{Error, ErrorKind};
        let denied = Error::from_raw_os_error(if cfg!(windows) { 5 } else { 13 });
        let expected = format!("Could not start MA Client: {denied}");
        assert_eq!(spawn_error(denied), expected);

        let custom = Error::new(ErrorKind::PermissionDenied, "private launch details");
        assert_eq!(
            spawn_error(custom),
            format!("Could not start MA Client: {}", ErrorKind::PermissionDenied)
        );
    }

    #[test]
    fn child_can_report_an_error_after_the_proxy_closes() {
        use std::io::{self, Write};
        const CHILD: &str = "MA_TEST_LATE_STDERR";
        if std::env::var_os(CHILD).is_some() {
            let mut go = [0];
            io::stdin().read_exact(&mut go).unwrap();
            eprintln!("late diagnostic");
            return;
        }

        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--nocapture",
            "child_can_report_an_error_after_the_proxy_closes",
        ])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
        let (mut child, diagnostics) = start(cmd).unwrap();
        // Close every parent-side stderr handle before permitting the write.
        drop(diagnostics);
        drop(child.stderr.take());
        child.stdin.take().unwrap().write_all(b"x").unwrap();
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn panic_hint_does_not_hide_the_reason() {
        use std::io::Write;
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&[b'x'; 8192]).unwrap();
        writeln!(file, "\nunknown preset").unwrap();
        writeln!(
            file,
            "note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace"
        )
        .unwrap();
        assert_eq!(last_diagnostic(file).as_deref(), Some("unknown preset"));
    }

    #[tokio::test]
    async fn early_exit_shows_only_the_last_diagnostic_and_only_on_failure() {
        for code in [0, 1] {
            #[cfg(windows)]
            let mut cmd = Command::new("cmd.exe");
            #[cfg(windows)]
            cmd.args([
                "/D",
                "/C",
                &format!("echo first 1>&2 & echo unknown preset 1>&2 & exit /b {code}"),
            ]);
            #[cfg(unix)]
            let mut cmd = Command::new("sh");
            #[cfg(unix)]
            cmd.args([
                "-c",
                &format!("echo first >&2; echo unknown preset >&2; exit {code}"),
            ]);
            let child = start(cmd).unwrap();
            let result = check_start(child).await;
            if code == 0 {
                assert_eq!(result, Ok(()));
            } else {
                assert_eq!(result.unwrap_err(), "unknown preset");
            }
        }
    }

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
            assert_eq!(cmd.get_current_dir(), Some(Path::new("Game folder")));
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
