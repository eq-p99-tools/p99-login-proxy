//! Read the launcher's per-installation choice and active MA Client receipt.
//! Never search the game directory, PATH, or inactive releases for a program.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    fs::{self, File, Metadata},
    io::Read,
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

const INSTALL: &str =
    "Install MA Client in EQ Launcher or choose a local executable in MA Client options.";
const INVALID: &str =
    "Cannot verify MA Client. Reinstall it or select the executable again in EQ Launcher.";
const FOLDER: &str = "Choose a local EverQuest installation folder in proxy settings.";
const MAX_CLIENT: u64 = 512 * 1024 * 1024;

#[derive(Deserialize)]
struct Clients {
    version: u32,
    choices: Vec<Saved>,
}

#[derive(Deserialize)]
struct Saved {
    location: String,
    directory: String,
    choice: Choice,
    sha256: Option<String>,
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
    target: String,
    size: u64,
    sha256: String,
}

/// Compare the full snapshot again after the protocol probe, before dispatch.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct VerifiedClient {
    path: PathBuf,
    sha256: String,
}

impl VerifiedClient {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

pub(crate) fn resolve(root: &Path) -> Result<VerifiedClient, String> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = std::env::home_dir().map(|p| p.join("Library/Application Support"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|p| p.join(".config")));
    resolve_in(root, &base.ok_or(INSTALL)?.join("eq-launcher")).map_err(String::from)
}

fn regular(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false; // Reparse point, including directory junctions.
        }
    }
    !meta.is_symlink()
}

fn local_dir(path: &Path) -> bool {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            || path
                .components()
                .any(|c| matches!(c, Component::Normal(s) if s.to_string_lossy().contains(':')))
        {
            return false;
        }
    }
    path.ancestors()
        .all(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && regular(&m)))
}

fn open_file(path: &Path, max: u64) -> Result<File, &'static str> {
    if !local_dir(path.parent().ok_or(INVALID)?) {
        return Err(INVALID);
    }
    let meta = fs::symlink_metadata(path).map_err(|_| INVALID)?;
    if !meta.is_file() || !regular(&meta) || !(1..=max).contains(&meta.len()) {
        return Err(INVALID);
    }
    let file = File::open(path).map_err(|_| INVALID)?;
    #[cfg(windows)]
    let links = winapi_util::file::information(&file)
        .map_err(|_| INVALID)?
        .number_of_links();
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&meta);
    if links != 1 {
        return Err(INVALID);
    }
    Ok(file)
}

fn read<T: serde::de::DeserializeOwned>(path: &Path, max: u64) -> Result<T, &'static str> {
    let mut bytes = Vec::new();
    open_file(path, max)?
        .take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 > max {
        return Err(INVALID);
    }
    serde_json::from_slice(&bytes).map_err(|_| INVALID)
}

fn hex(hash: &[u8]) -> String {
    let mut result = String::with_capacity(64);
    for byte in hash {
        let _ = write!(result, "{byte:02x}");
    }
    result
}

fn directory_id(root: &Path) -> Result<(u64, u64), &'static str> {
    #[cfg(windows)]
    let (volume, index) = {
        let dir = winapi_util::Handle::from_path_any(root).map_err(|_| FOLDER)?;
        let info = winapi_util::file::information(&dir).map_err(|_| FOLDER)?;
        (info.volume_serial_number(), info.file_index())
    };
    #[cfg(unix)]
    let (volume, index) = {
        use std::os::unix::fs::MetadataExt;
        let meta = root.metadata().map_err(|_| FOLDER)?;
        (meta.dev(), meta.ino())
    };
    if volume == 0 || index == 0 {
        return Err(FOLDER);
    }
    Ok((volume, index))
}

// Catch alternate drive names and case variations as well as literal paths.
fn contains(directory: &Path, child_dir: &Path) -> Result<bool, &'static str> {
    let id = directory_id(directory)?;
    for ancestor in child_dir.ancestors() {
        if directory_id(ancestor)? == id {
            return Ok(true);
        }
    }
    Ok(false)
}

// Matches eq-install's preferences::identity. A directory replaced at the
// same path must not inherit the previous installation's manual executable.
fn identity(root: &Path) -> Result<(String, String), &'static str> {
    let (volume, index) = directory_id(root)?;
    let created = root
        .metadata()
        .and_then(|meta| meta.created())
        .map_err(|_| FOLDER)?
        .duration_since(UNIX_EPOCH)
        .map_err(|_| FOLDER)?
        .as_nanos();
    if created == 0 {
        return Err(FOLDER);
    }
    Ok((
        hex(&Sha256::digest(root.as_os_str().as_encoded_bytes())),
        hex(&Sha256::digest(format!("{volume}:{index}:{created}"))),
    ))
}

fn client_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    #[cfg(windows)]
    let Some(stem) = name.strip_suffix(".exe") else {
        return false;
    };
    #[cfg(unix)]
    let stem = name.strip_suffix(".appimage").unwrap_or(&name);
    if matches!(stem, "ma-client" | "eq-client") {
        return true;
    }
    let Some(v) = stem
        .strip_prefix("ma-client-")
        .or_else(|| stem.strip_prefix("eq-client-"))
    else {
        return false;
    };
    let version = [
        "-x86_64-pc-windows-msvc",
        "-x86_64-unknown-linux-gnu",
        "-aarch64-apple-darwin",
        "-x86_64-apple-darwin",
    ]
    .into_iter()
    .find_map(|suffix| v.strip_suffix(suffix))
    .unwrap_or(v);
    semver::Version::parse(version.strip_prefix('v').unwrap_or(version)).is_ok()
}

fn verified(path: PathBuf, sha: &str, size: Option<u64>) -> Result<VerifiedClient, &'static str> {
    if !client_name(&path) {
        return Err(INVALID);
    }
    let file = open_file(&path, MAX_CLIENT)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file.metadata().map_err(|_| INVALID)?.permissions().mode();
        let execute = if size.is_some() { 0o100 } else { 0o111 };
        if mode & execute == 0 || mode & 0o7022 != 0 {
            return Err(INVALID);
        }
    }
    let mut digest = Sha256::new();
    let mut bytes = file.take(MAX_CLIENT + 1);
    let mut buffer = [0; 64 * 1024];
    let mut length = 0;
    loop {
        let n = bytes.read(&mut buffer).map_err(|_| INVALID)?;
        if n == 0 {
            break;
        }
        length += n as u64;
        digest.update(&buffer[..n]);
    }
    let sha256 = hex(&digest.finalize());
    if length > MAX_CLIENT || size.is_some_and(|s| s != length) || sha256 != sha {
        return Err(INVALID);
    }
    Ok(VerifiedClient {
        path: path.canonicalize().map_err(|_| INVALID)?,
        sha256,
    })
}

fn resolve_in(root: &Path, prefs: &Path) -> Result<VerifiedClient, &'static str> {
    if !local_dir(root) {
        return Err(FOLDER);
    }
    let root = root.canonicalize().map_err(|_| FOLDER)?;
    if !prefs.try_exists().map_err(|_| INVALID)? {
        return Err(INSTALL);
    }
    if !local_dir(prefs) || contains(&root, prefs)? {
        return Err(INVALID);
    }
    let store = prefs.join("ma-client");
    let installed = store.try_exists().map_err(|_| INVALID)?;
    if installed && (!local_dir(&store) || contains(&store, &root)?) {
        return Err(INVALID);
    }
    let mut pinned = None;
    let path = prefs.join("clients.json");
    if !matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        let clients: Clients = read(&path, 256 * 1024)?;
        if clients.version != 1 {
            return Err(INVALID);
        }
        let (location, directory) = identity(&root)?;
        let mut matching = clients
            .choices
            .into_iter()
            .filter(|c| c.location == location);
        if let Some(entry) = matching.next() {
            if entry.directory != directory || matching.next().is_some() {
                return Err(INVALID);
            }
            if let Choice::Manual(path) = entry.choice {
                let parent = path.parent().filter(|p| local_dir(p)).ok_or(INVALID)?;
                let sha = entry.sha256.ok_or(INVALID)?;
                if !installed || !contains(&store, parent)? {
                    return verified(path, &sha, None);
                }
                // A manually selected executable inside the managed store
                // must still be the active release and match both receipts.
                if !path
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && regular(&m))
                {
                    return Err(INVALID);
                }
                pinned = Some(VerifiedClient {
                    path: path.canonicalize().map_err(|_| INVALID)?,
                    sha256: sha,
                });
            }
        }
    }

    // Managed releases are shared across installations. macOS supports a
    // manually chosen executable only, as in the launcher.
    let current = store.join("current.json");
    if !current.try_exists().map_err(|_| INVALID)? {
        return Err(INSTALL);
    }
    let asset = read::<Current>(&current, 4096)?.active;
    let target = if cfg!(all(windows, target_arch = "x86_64")) {
        "x86_64-pc-windows-msvc"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-gnu"
    } else {
        return Err(INSTALL);
    };
    if asset.target != target
        || asset.release.len() > 64
        || !semver::Version::parse(&asset.release).is_ok_and(|v| v.build.is_empty())
    {
        return Err(INVALID);
    }
    let path = store.join(format!(
        "ma-client-{}{}",
        asset.release,
        std::env::consts::EXE_SUFFIX
    ));
    let active = verified(path, &asset.sha256, Some(asset.size))?;
    if pinned.is_some_and(|manual| manual != active) {
        return Err(INVALID);
    }
    Ok(active)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let game = base.join("EverQuest Titanium");
        let prefs = base.join("eq-launcher");
        fs::create_dir(&game).unwrap();
        fs::create_dir(&prefs).unwrap();
        (dir, game, prefs)
    }

    fn executable(parent: &Path, name: &str) -> PathBuf {
        let path = parent.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        fs::write(&path, b"fixture").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn select(game: &Path, prefs: &Path, exe: &Path) {
        let (location, directory) = identity(game).unwrap();
        let saved = json!({"version":1,"choices":[{"choice":{"manual":exe},
            "location":location,"directory":directory,"titanium_default":true,
            "sha256":hex(&Sha256::digest(fs::read(exe).unwrap()))}]});
        fs::write(prefs.join("clients.json"), saved.to_string()).unwrap();
    }

    #[test]
    fn manual_selection_is_pinned_to_folder_and_bytes_even_with_titanium_default() {
        let (dir, game, prefs) = fixture();
        let exe = executable(&dir.path().canonicalize().unwrap(), "eq-client");
        executable(&game, "ma-client");
        assert_eq!(resolve_in(&game, &prefs), Err(INSTALL));
        select(&game, &prefs, &exe);
        let before = resolve_in(&game, &prefs).unwrap();
        assert_eq!(before.path(), exe);
        fs::write(&exe, b"changed").unwrap();
        assert_eq!(resolve_in(&game, &prefs), Err(INVALID));
        select(&game, &prefs, &exe);
        let after = resolve_in(&game, &prefs).unwrap();
        assert_eq!(after.path(), before.path());
        assert_ne!(after, before);
        fs::write(&exe, b"fixture").unwrap();
        select(&game, &prefs, &exe);
        assert_eq!(resolve_in(&game, &prefs).unwrap(), before);
        fs::rename(&game, game.with_file_name("old")).unwrap();
        fs::create_dir(&game).unwrap();
        assert_eq!(resolve_in(&game, &prefs), Err(INVALID));
    }

    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    #[test]
    fn uses_only_active_managed_release_with_matching_target_size_and_hash() {
        let (_dir, game, prefs) = fixture();
        let store = prefs.join("ma-client");
        fs::create_dir(&store).unwrap();
        let exe = executable(&store, "ma-client-0.1.2-rc.1");
        let inactive = executable(&store, "ma-client-0.1.3");
        assert_eq!(resolve_in(&game, &prefs), Err(INSTALL));
        let asset = json!({"release":"0.1.2-rc.1","size":7,"sha256":hex(&Sha256::digest(b"fixture")),
            "target":if cfg!(windows) {"x86_64-pc-windows-msvc"} else {"x86_64-unknown-linux-gnu"}});
        let pointer = store.join("current.json");
        let save = |active| {
            fs::write(
                &pointer,
                json!({"active":active, "highest":asset, "previous":null, "started":true})
                    .to_string(),
            )
            .unwrap()
        };
        for (field, invalid) in [
            ("release", json!("../other")),
            ("target", json!("another-platform")),
            ("size", json!(8)),
            ("sha256", json!("a".repeat(64))),
        ] {
            let mut changed = asset.clone();
            changed[field] = invalid;
            save(changed);
            assert_eq!(resolve_in(&game, &prefs), Err(INVALID));
        }
        save(asset.clone());
        let active = resolve_in(&game, &prefs).unwrap();
        assert_eq!(active.path(), exe);
        // Identical bytes in another release cannot authorize its path.
        select(&game, &prefs, &inactive);
        assert_eq!(resolve_in(&game, &prefs), Err(INVALID));
        select(&game, &prefs, &exe);
        assert_eq!(resolve_in(&game, &prefs), Ok(active));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o655)).unwrap();
            assert_eq!(resolve_in(&game, &prefs), Err(INVALID));
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::hard_link(exe, store.join("link")).unwrap();
        assert_eq!(resolve_in(&game, &prefs), Err(INVALID));
    }

    #[test]
    fn rejects_non_client_names_and_oversized_or_malformed_preferences() {
        let (_dir, game, prefs) = fixture();
        for name in [
            "eq-client-v0.1.2-rc.1-x86_64-pc-windows-msvc",
            "ma-client-0.1.2",
        ] {
            assert!(client_name(&executable(&prefs, name)));
        }
        for name in ["eqgame", "ma-client-helper", "eq-client --online"] {
            assert!(!client_name(&executable(&prefs, name)));
        }
        for data in [vec![b' '; 256 * 1024 + 1], b"{".to_vec()] {
            fs::write(prefs.join("clients.json"), data).unwrap();
            assert_eq!(resolve_in(&game, &prefs), Err(INVALID));
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_parent_and_files() {
        use std::os::unix::fs::symlink;
        let (_dir, game, prefs) = fixture();
        let exe = executable(&prefs, "eq-client");
        let alias = game.join("client");
        symlink(&prefs, &alias).unwrap();
        assert!(open_file(&alias.join("eq-client"), MAX_CLIENT).is_err());
        symlink(exe, prefs.join("ma-client")).unwrap();
        assert!(open_file(&prefs.join("ma-client"), MAX_CLIENT).is_err());
    }
}
