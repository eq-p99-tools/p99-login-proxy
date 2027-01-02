//! Read the launcher's per-installation choice and active MA Client receipt.
//! Never search the game directory, PATH, or inactive releases for a program.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

const INSTALL: &str =
    "Install MA Client in EQ Launcher or choose a local executable in MA Client options.";
const INVALID: &str =
    "Cannot verify MA Client. Reinstall it or select the executable again in EQ Launcher.";
const FOLDER: &str = "Choose a local EverQuest installation folder in proxy settings.";

#[derive(Deserialize)]
struct Clients {
    version: u32,
    choices: Vec<Saved>,
}

#[derive(Deserialize)]
struct Saved {
    location: String,
    choice: Choice,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Choice {
    Original,
    Managed,
    Manual(PathBuf),
}

#[derive(Deserialize)]
struct Current {
    active: Asset,
}

#[derive(Deserialize)]
struct Asset {
    release: String,
}

// Use the same live lookup for the roster and the launch. A launcher change
// can replace either the per-installation choice or the active release.
pub(crate) async fn find(root: Option<PathBuf>) -> Option<(PathBuf, PathBuf)> {
    let root = root.filter(|p| p.is_absolute())?;
    tokio::task::spawn_blocking(move || {
        let exe = resolve(&root).ok()?;
        Some((root, exe))
    })
    .await
    .ok()?
}

fn resolve(root: &Path) -> Result<PathBuf, &'static str> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = std::env::home_dir().map(|p| p.join("Library/Application Support"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|p| p.join(".config")));
    resolve_in(root, &base.ok_or(INSTALL)?.join("eq-launcher"))
}

// EQ Launcher keys clients.json by the canonical installation path.
fn location(root: &Path) -> String {
    let mut result = String::with_capacity(64);
    for byte in &Sha256::digest(root.as_os_str().as_encoded_bytes()) {
        let _ = write!(result, "{byte:02x}");
    }
    result
}

fn resolve_in(root: &Path, prefs: &Path) -> Result<PathBuf, &'static str> {
    let root = root.canonicalize().map_err(|_| FOLDER)?;
    if !root.is_dir() {
        return Err(FOLDER);
    }
    let path = prefs.join("clients.json");
    if path.try_exists().map_err(|_| INVALID)? {
        let clients: Clients =
            serde_json::from_slice(&fs::read(path).map_err(|_| INVALID)?).map_err(|_| INVALID)?;
        if clients.version != 1 {
            return Err(INVALID);
        }
        let key = location(&root);
        if let Some(Saved {
            choice: Choice::Manual(path),
            ..
        }) = clients.choices.into_iter().find(|c| c.location == key)
        {
            return (path.is_absolute() && path.is_file())
                .then_some(path)
                .ok_or(INSTALL);
        }
    }
    let store = prefs.join("ma-client");
    let receipt = fs::read(store.join("current.json")).map_err(|_| INSTALL)?;
    let current: Current = serde_json::from_slice(&receipt).map_err(|_| INVALID)?;
    let release = current.active.release;
    if release.len() > 64 || !semver::Version::parse(&release).is_ok_and(|v| v.build.is_empty()) {
        return Err(INVALID);
    }
    let path = store.join(format!(
        "ma-client-{release}{}",
        std::env::consts::EXE_SUFFIX
    ));
    path.is_file().then_some(path).ok_or(INSTALL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let prefs = dir.path().join("eq-launcher");
        let game = dir.path().join("EverQuest");
        fs::create_dir_all(prefs.join("ma-client")).unwrap();
        fs::create_dir(&game).unwrap();
        (dir, game.canonicalize().unwrap(), prefs)
    }
    fn select(game: &Path, prefs: &Path, exe: &Path) {
        let saved = json!({"version":1,"choices":[{"location":location(game),"choice":{"manual":exe},"sha256":"before rebuild"}]});
        fs::write(prefs.join("clients.json"), saved.to_string()).unwrap();
    }
    fn active(prefs: &Path, release: &str) {
        fs::write(
            prefs.join("ma-client/current.json"),
            json!({"active":{"release":release}}).to_string(),
        )
        .unwrap();
    }

    #[test]
    fn installation_and_removal_are_visible_on_the_next_lookup() {
        let (dir, game, prefs) = fixture();
        let managed = prefs.join(format!(
            "ma-client/ma-client-1.2.3{}",
            std::env::consts::EXE_SUFFIX
        ));
        active(&prefs, "1.2.3");
        assert_eq!(resolve_in(&game, &prefs), Err(INSTALL));
        fs::write(&managed, b"client").unwrap();
        assert_eq!(resolve_in(&game, &prefs), Ok(managed.clone()));
        fs::remove_file(&managed).unwrap();
        assert_eq!(resolve_in(&game, &prefs), Err(INSTALL));

        let local = dir.path().join("local.exe");
        select(&game, &prefs, &local);
        fs::write(&local, b"client").unwrap();
        assert_eq!(resolve_in(&game, &prefs), Ok(local.clone()));
        fs::remove_file(local).unwrap();
        assert_eq!(resolve_in(&game, &prefs), Err(INSTALL));
    }

    #[test]
    fn manual_choice_survives_rebuild_and_hard_links() {
        let (dir, game, prefs) = fixture();
        let exe = dir.path().join("local.exe");
        select(&game, &prefs, &exe);
        fs::write(&exe, b"first").unwrap();
        fs::hard_link(&exe, dir.path().join("second.exe")).unwrap();
        fs::write(&exe, b"rebuilt").unwrap();
        assert_eq!(resolve_in(&game, &prefs), Ok(exe));
    }

    #[cfg(unix)]
    #[test]
    fn linked_game_folder_uses_the_same_choice() {
        let (dir, game, prefs) = fixture();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&game, &alias).unwrap();
        let exe = dir.path().join("local");
        fs::write(&exe, b"client").unwrap();
        select(&game, &prefs, &exe);
        assert_eq!(resolve_in(&alias, &prefs), Ok(exe));
    }

    #[test]
    fn only_the_matching_installation_overrides_the_active_release() {
        let (dir, game, prefs) = fixture();
        assert_eq!(resolve_in(&game, &prefs), Err(INSTALL));
        active(&prefs, "1.2.3-rc.1");
        let exe = prefs.join(format!(
            "ma-client/ma-client-1.2.3-rc.1{}",
            std::env::consts::EXE_SUFFIX
        ));
        assert_eq!(resolve_in(&game, &prefs), Err(INSTALL));
        fs::write(&exe, b"client").unwrap();
        select(&game, &prefs, &dir.path().join("missing.exe"));
        assert_eq!(resolve_in(&game, &prefs), Err(INSTALL));
        assert_eq!(resolve_in(dir.path(), &prefs), Ok(exe));
    }

    #[test]
    fn receipt_can_only_name_a_version() {
        let (_dir, game, prefs) = fixture();
        for release in [
            "../other",
            r"..\other",
            "1.0.0/../../file",
            "1.2.3+extra",
            "v1.2.3",
            "",
        ] {
            active(&prefs, release);
            assert_eq!(resolve_in(&game, &prefs), Err(INVALID));
        }
    }
}
