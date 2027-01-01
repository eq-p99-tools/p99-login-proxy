use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use tracing::{debug, info, warn};

use crate::eqhost::EqHostWriter;

const RUSTLE_MARKERS: &[&str] = &[
    "iw_bag1_slot9",
    "iw_bag1_slot10",
    "iw_bag2_slot9",
    "iw_bag2_slot10",
    "iw_bag3_slot9",
    "iw_bag3_slot10",
    "iw_bag4_slot9",
    "iw_bag4_slot10",
    "iw_bag5_slot9",
    "iw_bag5_slot10",
    "iw_bag6_slot9",
    "iw_bag6_slot10",
    "iw_bag7_slot9",
    "iw_bag7_slot10",
    "iw_bag8_slot9",
    "iw_bag8_slot10",
];

const DEFAULT_EQ_PATHS: &[&str] = &[
    r"Program Files (x86)\EverQuest",
    r"Program Files\EverQuest",
    r"EverQuest",
    r"Games\EverQuest",
    r"Program Files (x86)\Sony\EverQuest",
    r"Program Files\Sony\EverQuest",
];

/// True when *path* contains ``eqgame.exe`` (Python ``is_valid_eq_directory``).
pub fn is_valid_eq_directory(path: &Path) -> bool {
    path.is_dir() && path.join("eqgame.exe").is_file()
}

#[cfg(windows)]
fn available_drives() -> Vec<PathBuf> {
    (b'A'..=b'Z')
        .filter_map(|letter| {
            let drive = format!("{}:\\", letter as char);
            PathBuf::from(&drive)
                .exists()
                .then_some(PathBuf::from(drive))
        })
        .collect()
}

#[cfg(not(windows))]
fn available_drives() -> Vec<PathBuf> {
    Vec::new()
}

/// Folders that can hold a portable EverQuest install next to this process.
///
/// An AppImage's working directory stays inside its mount so WebKit can spawn
/// helper processes. The install beside the AppImage file is checked first.
fn launch_neighbor_directories(cwd: Option<&Path>, appimage: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(parent) = appimage.and_then(Path::parent) {
        dirs.push(parent.to_path_buf());
    }
    if let Some(cwd) = cwd {
        if !dirs.iter().any(|dir| dir == cwd) {
            dirs.push(cwd.to_path_buf());
        }
    }
    dirs
}

/// Trim blank space and one matching pair of surrounding quotes, as Explorer's
/// "Copy as path" adds. `None` for an empty path.
pub fn normalize_eq_directory(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let bytes = trimmed.as_bytes();
    let unquoted = if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    let path = unquoted.trim();
    if path.is_empty() {
        None
    } else {
        Some(path.to_string())
    }
}

/// Locate EverQuest using legacy v1 heuristics (configured override, beside the app, default paths).
pub fn find_eq_directory(configured: Option<&str>) -> Option<PathBuf> {
    if let Some(dir) = configured.and_then(normalize_eq_directory) {
        let path = PathBuf::from(dir);
        if is_valid_eq_directory(&path) {
            return Some(path);
        }
    }

    let cwd = std::env::current_dir().ok();
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    for dir in launch_neighbor_directories(cwd.as_deref(), appimage.as_deref()) {
        if is_valid_eq_directory(&dir) {
            info!(path = %dir.display(), "found EverQuest beside the running app");
            return Some(dir);
        }
    }

    for drive in available_drives() {
        for subpath in DEFAULT_EQ_PATHS {
            let candidate = drive.join(subpath);
            if is_valid_eq_directory(&candidate) {
                info!(path = %candidate.display(), "found EverQuest in a default install path");
                return Some(candidate);
            }
        }
    }

    #[cfg(not(windows))]
    {
        for candidate in find_wine_eq_directories() {
            if is_valid_eq_directory(&candidate) {
                info!(path = %candidate.display(), "found EverQuest in a Wine/Proton prefix");
                return Some(candidate);
            }
        }
    }

    None
}

#[cfg(not(windows))]
fn find_wine_eq_directories() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let home = directories::BaseDirs::new()
        .map(|dirs| dirs.home_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("/"));

    let mut wine_prefixes = vec![home.join(".wine")];
    if let Ok(prefix) = std::env::var("WINEPREFIX") {
        if !prefix.trim().is_empty() {
            wine_prefixes.push(PathBuf::from(prefix));
        }
    }

    let lutris_dir = home.join("Games");
    if lutris_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&lutris_dir) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    wine_prefixes.push(entry.path());
                }
            }
        }
    }

    for prefix in wine_prefixes {
        if !prefix.is_dir() {
            continue;
        }
        let drive_c = prefix.join("drive_c");
        if !drive_c.is_dir() {
            continue;
        }
        for subpath in DEFAULT_EQ_PATHS {
            candidates.push(drive_c.join(subpath));
        }
    }

    candidates
}

/// When ``eq_directory`` is blank, discover EQ, persist it, and return the path.
pub fn discover_and_persist_eq_directory(
    file: &mut crate::config::ConfigFileV1,
    config_path: &Path,
) -> Option<PathBuf> {
    if let Some(dir) = file
        .eq_directory
        .as_deref()
        .and_then(normalize_eq_directory)
    {
        return Some(PathBuf::from(dir));
    }

    let discovered = find_eq_directory(None)?;
    let path_str = discovered.to_string_lossy().into_owned();
    file.eq_directory = Some(path_str.clone());
    if let Err(error) = crate::proxyconfig_ini::write_proxyconfig_ini(config_path, file) {
        warn!(%error, path = %config_path.display(), "could not persist discovered EverQuest directory");
    } else {
        info!(eq_directory = %path_str, "discovered and persisted EverQuest directory");
    }
    Some(discovered)
}

/// Read ``Log=`` from ``eqclient.ini`` under *eq_dir* (Python ``read_eqclient_log_enabled``).
pub fn read_eqclient_log_enabled(eq_dir: &Path) -> Option<bool> {
    let path = eq_dir.join("eqclient.ini");
    if !path.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    parse_eqclient_log(&raw)
}

fn parse_eqclient_log(raw: &str) -> Option<bool> {
    let mut in_defaults = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let section = trimmed[1..trimmed.len() - 1].trim().to_lowercase();
            in_defaults = section == "defaults";
            continue;
        }
        if !in_defaults {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("log") {
            return Some(value.trim().eq_ignore_ascii_case("true"));
        }
    }
    None
}

/// EQ folder readiness for the Proxy tab badge (eqhost proxy line + eqclient logging).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EqConfigStatus {
    pub eqhost_proxy_enabled: bool,
    pub eqclient_log_enabled: bool,
}

impl EqConfigStatus {
    pub fn evaluate(eq_dir: &Path, listen_host: &str, listen_port: u16) -> Self {
        Self {
            eqhost_proxy_enabled: EqHostWriter::is_proxy_enabled_in_directory(
                eq_dir,
                listen_host,
                listen_port,
            ),
            eqclient_log_enabled: read_eqclient_log_enabled(eq_dir) == Some(true),
        }
    }

    pub fn enabled(&self) -> bool {
        self.eqhost_proxy_enabled && self.eqclient_log_enabled
    }
}

/// Ensure ``Log=TRUE`` is set in ``eqclient.ini`` (Python ``ensure_eqclient_log_enabled``).
pub fn ensure_eqclient_log_enabled(eq_dir: &Path) -> bool {
    let path = eq_dir.join("eqclient.ini");
    if !path.is_file() {
        return false;
    }

    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) => {
            debug!(path = %path.display(), error = %e, "could not read eqclient.ini");
            return false;
        }
    };

    let new_content = enable_log_in_defaults(&content);

    if new_content == content {
        return true;
    }

    try_clear_readonly(eq_dir);
    try_clear_readonly(&path);

    let backup_path = path.with_extension("ini.bak");
    if std::fs::copy(&path, &backup_path).is_err() {
        debug!(path = %path.display(), "could not back up eqclient.ini");
        return false;
    }
    info!(backup = %backup_path.display(), "backed up eqclient.ini");

    match std::fs::write(&path, &new_content) {
        Ok(()) => {
            let enabled = read_eqclient_log_enabled(eq_dir) == Some(true);
            if enabled {
                info!(path = %path.display(), "set Log=TRUE in eqclient.ini");
            } else {
                warn!(path = %path.display(), "eqclient.ini write completed but Log=TRUE was not detected");
            }
            enabled
        }
        Err(e) => {
            warn!(path = %path.display(), error = %e, "could not write eqclient.ini");
            false
        }
    }
}

fn enable_log_in_defaults(content: &str) -> String {
    let newline = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    let defaults_index = lines
        .iter()
        .position(|line| line.trim().eq_ignore_ascii_case("[defaults]"));

    let Some(defaults_index) = defaults_index else {
        let body = content
            .trim_start_matches('\u{feff}')
            .trim_start_matches(['\r', '\n']);
        return format!("[Defaults]{newline}Log=TRUE{newline}{body}");
    };

    let section_end = lines
        .iter()
        .enumerate()
        .skip(defaults_index + 1)
        .find(|(_, line)| {
            let trimmed = line.trim();
            trimmed.starts_with('[') && trimmed.ends_with(']')
        })
        .map(|(index, _)| index)
        .unwrap_or(lines.len());

    if let Some(log_index) = (defaults_index + 1..section_end).find(|index| {
        lines[*index]
            .split_once('=')
            .is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("log"))
    }) {
        lines[log_index] = "Log=TRUE".to_string();
    } else {
        lines.insert(defaults_index + 1, "Log=TRUE".to_string());
    }

    let mut output = lines.join(newline);
    if content.ends_with('\n') {
        output.push_str(newline);
    }
    output
}

/// Best-effort removal of the read-only flag before writing EQ config files.
pub fn try_clear_readonly(path: &Path) {
    try_clear_readonly_impl(path);
}

#[cfg(unix)]
fn try_clear_readonly_impl(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(perms.mode() | 0o200);
        let _ = std::fs::set_permissions(path, perms);
    }
}

#[cfg(windows)]
#[allow(clippy::permissions_set_readonly_false)] // Safe on Windows; this function is not compiled on Unix.
fn try_clear_readonly_impl(path: &Path) {
    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    let mut permissions = metadata.permissions();
    if !permissions.readonly() {
        return;
    }
    permissions.set_readonly(false);
    if let Err(error) = std::fs::set_permissions(path, permissions) {
        warn!(
            path = %path.display(),
            %error,
            "could not clear read-only attribute; continuing without changing permissions"
        );
    }
}

#[cfg(not(any(unix, windows)))]
fn try_clear_readonly_impl(_path: &Path) {}

/// Scan ``uifiles/`` under each EQ root for Rustle UI fingerprints.
pub fn detect_rustle_ui(eq_roots: &[PathBuf]) -> bool {
    for root in eq_roots {
        let uifiles = root.join("uifiles");
        if !uifiles.is_dir() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&uifiles) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if check_dir_for_rustle(&path) {
                warn!(dir = %path.display(), "Rustle UI detected");
                return true;
            }
        }
    }
    false
}

fn check_dir_for_rustle(dir: &Path) -> bool {
    let inv = dir.join("EQUI_Inventory.xml");
    if !inv.is_file() {
        return false;
    }
    let Ok(content) = std::fs::read_to_string(&inv) else {
        return false;
    };
    let lc = content.to_lowercase();
    RUSTLE_MARKERS.iter().any(|m| lc.contains(m))
}

/// Build ``client_settings`` for WebSocket auth (Python ``get_client_settings``).
pub fn get_client_settings(
    eq_roots: &[PathBuf],
    rustle_checked: bool,
    rustle_present: bool,
) -> Value {
    let primary = eq_roots.first();
    let Some(eq_dir) = primary else {
        return json!({});
    };
    let log_enabled = read_eqclient_log_enabled(eq_dir).unwrap_or(false);
    let mut settings = json!({ "log_enabled": log_enabled });
    if rustle_checked {
        settings["rustle_present"] = json!(rustle_present);
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parses_log_setting() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("eqclient.ini"),
            "[Defaults]\nLog=TRUE\nOther=1\n",
        )
        .unwrap();
        assert_eq!(read_eqclient_log_enabled(dir.path()), Some(true));
    }

    #[test]
    fn enables_log_inside_defaults_without_touching_other_sections() {
        let input = "[Defaults]\r\nSound=TRUE\r\n[KeyMaps]\r\nLog=FALSE\r\n";
        let output = enable_log_in_defaults(input);
        assert_eq!(
            output,
            "[Defaults]\r\nLog=TRUE\r\nSound=TRUE\r\n[KeyMaps]\r\nLog=FALSE\r\n"
        );
        assert_eq!(parse_eqclient_log(&output), Some(true));
    }

    #[test]
    fn repairs_missing_defaults_section() {
        let output = enable_log_in_defaults("Sound=TRUE\n[KeyMaps]\nKey=1\n");
        assert!(output.starts_with("[Defaults]\nLog=TRUE\nSound=TRUE\n"));
        assert_eq!(parse_eqclient_log(&output), Some(true));
    }

    #[test]
    fn eq_config_status_requires_proxy_and_log() {
        let dir = TempDir::new().unwrap();
        let eq_dir = dir.path();
        std::fs::write(eq_dir.join("eqclient.ini"), "[Defaults]\nLog=TRUE\n").unwrap();
        std::fs::write(
            eq_dir.join("eqhost.txt"),
            "[LoginServer]\nHost=localhost:5998\n",
        )
        .unwrap();
        let status = EqConfigStatus::evaluate(eq_dir, "127.0.0.1", 5998);
        assert!(status.eqhost_proxy_enabled);
        assert!(status.eqclient_log_enabled);
        assert!(status.enabled());

        std::fs::write(eq_dir.join("eqclient.ini"), "[Defaults]\nLog=FALSE\n").unwrap();
        let disabled_log = EqConfigStatus::evaluate(eq_dir, "127.0.0.1", 5998);
        assert!(disabled_log.eqhost_proxy_enabled);
        assert!(!disabled_log.eqclient_log_enabled);
        assert!(!disabled_log.enabled());
    }

    #[test]
    fn find_eq_directory_detects_valid_install() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("eqgame.exe"), b"stub").unwrap();
        assert!(find_eq_directory(Some(dir.path().to_str().unwrap())).is_some());
    }

    #[test]
    fn quoted_pasted_path_finds_the_install() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("eqgame.exe"), b"stub").unwrap();
        let plain = dir.path().to_string_lossy();
        let quoted = format!("  \"{plain}\"  ");
        assert_eq!(
            find_eq_directory(Some(&quoted)),
            Some(dir.path().to_path_buf())
        );
        assert_eq!(
            normalize_eq_directory(&format!("'{plain}'")),
            Some(plain.into_owned())
        );
        assert_eq!(normalize_eq_directory(" \"  \" "), None);
    }

    #[test]
    fn an_appimage_still_finds_everquest_beside_the_file() {
        let root = TempDir::new().unwrap();
        let app_dir = root.path().join("eq");
        let mount = root.path().join("mount").join("usr");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::create_dir_all(&mount).unwrap();
        std::fs::write(app_dir.join("eqgame.exe"), b"stub").unwrap();
        let appimage = app_dir.join("P99LoginProxy.AppImage");

        let neighbors = launch_neighbor_directories(Some(&mount), Some(&appimage));

        assert_eq!(neighbors[0], app_dir);
        assert!(is_valid_eq_directory(&neighbors[0]));
        assert!(!is_valid_eq_directory(&neighbors[1]));
    }

    #[cfg(windows)]
    #[test]
    fn clears_readonly_without_spawning_a_console_process() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("eqhost.txt");
        std::fs::write(&path, b"[LoginServer]\n").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();

        try_clear_readonly(&path);

        assert!(!std::fs::metadata(path).unwrap().permissions().readonly());
    }
}
