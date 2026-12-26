use std::path::Path;

use thiserror::Error;

use crate::eq_config;

#[derive(Debug, Error)]
pub enum EqHostError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("eq directory invalid: missing eqgame.exe")]
    InvalidDirectory,
    #[error("eqhost.txt not found")]
    MissingEqHost,
    #[error("no backup file found. The proxy has not been enabled yet.")]
    MissingBackup,
}

struct HostFile {
    bytes: Vec<u8>,
    modified: Option<std::time::SystemTime>,
}

const BOM: &[u8] = b"\xef\xbb\xbf";

fn body(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(BOM).unwrap_or(bytes)
}

// A legacy editor may write accented comments in the local code page.
// Copy comments verbatim and only interpret the settings as text.
fn setting(line: &[u8]) -> Result<&str, std::str::Utf8Error> {
    if matches!(line.trim_ascii_start().first(), Some(b'#' | b';')) {
        Ok("")
    } else {
        std::str::from_utf8(line).map(str::trim)
    }
}

fn hosts(bytes: &[u8]) -> impl Iterator<Item = &str> {
    body(bytes)
        .split(|&b| b == b'\n')
        .filter_map(|line| setting(line).ok())
        .filter(|line| {
            line.get(..5)
                .is_some_and(|k| k.eq_ignore_ascii_case("host="))
        })
}

fn loopback(line: &str) -> bool {
    let Some((host, port)) = line
        .split_once('=')
        .and_then(|(_, value)| value.rsplit_once(':'))
    else {
        return false;
    };
    (host.trim() == "127.0.0.1" || host.trim().eq_ignore_ascii_case("localhost"))
        && port.trim().parse::<u16>().is_ok()
}

impl HostFile {
    fn read(path: &Path) -> Result<Option<Self>, EqHostError> {
        use std::io::Read;

        let mut file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        for line in body(&bytes).split(|&b| b == b'\n') {
            setting(line).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        }
        let modified = file.metadata().and_then(|m| m.modified()).ok();
        Ok(Some(Self { bytes, modified }))
    }

    // A leftover listener on an old port is not a new direct login server.
    // With a real server beside it, preserve the player's mixed host list.
    fn stale_listener(&self, saved: &Self, proxy: impl Fn(&str) -> bool) -> bool {
        let mut other_port = false;
        for line in hosts(&self.bytes) {
            if !loopback(line) {
                return false;
            }
            other_port |= !proxy(line);
        }
        other_port && hosts(&saved.bytes).any(|line| !loopback(line) && !proxy(line))
    }

    // Ties and missing timestamps favor edits over the backup.
    fn preferred<'a>(
        current: Option<&'a Self>,
        backup: Option<&'a Self>,
        generated: &str,
        proxy: impl Fn(&str) -> bool,
    ) -> Option<&'a [u8]> {
        match (current, backup) {
            (Some(file), Some(saved))
                if file.bytes == generated.as_bytes()
                    || file.stale_listener(saved, proxy)
                    || matches!((file.modified, saved.modified), (Some(a), Some(b)) if a < b) =>
            {
                Some(&saved.bytes)
            }
            (Some(file), _) => Some(&file.bytes),
            (None, saved) => saved.map(|file| file.bytes.as_slice()),
        }
    }
}

pub struct EqHostWriter;

impl EqHostWriter {
    pub fn validate_eq_directory(dir: &Path) -> Result<(), EqHostError> {
        let exe = dir.join("eqgame.exe");
        if exe.is_file() {
            return Ok(());
        }
        #[cfg(unix)]
        {
            if std::fs::read_dir(dir)?.flatten().any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case("eqgame.exe")
            }) {
                return Ok(());
            }
        }
        Err(EqHostError::InvalidDirectory)
    }

    pub fn read_eqhost(dir: &Path) -> Result<String, EqHostError> {
        let path = dir.join("eqhost.txt");
        if !path.is_file() {
            return Err(EqHostError::MissingEqHost);
        }
        let bytes = std::fs::read(path)?;
        let text = String::from_utf8_lossy(&bytes).to_string();
        Ok(text.trim_start_matches('\u{feff}').to_string())
    }

    pub fn write_eqhost(dir: &Path, content: &str) -> Result<(), EqHostError> {
        Self::validate_eq_directory(dir)?;
        let path = dir.join("eqhost.txt");
        Self::prepare_eqhost_for_write(dir, &path);
        Self::atomic_write(&path, content)?;
        Ok(())
    }

    pub fn proxy_line(listen_host: &str, listen_port: u16) -> String {
        format!("Host={listen_host}:{listen_port}")
    }

    /// Address written to eqhost.txt for the EQ client. When the UDP socket binds to
    /// `0.0.0.0`, EQ still connects via loopback (`127.0.0.1` / `localhost`).
    pub fn eqhost_client_host(listen_host: &str) -> &str {
        if listen_host == "0.0.0.0" {
            "127.0.0.1"
        } else {
            listen_host
        }
    }

    pub fn proxy_file_content(listen_host: &str, listen_port: u16) -> String {
        format!(
            "[LoginServer]\n{}\n",
            Self::proxy_line(listen_host, listen_port)
        )
    }

    pub fn default_login_server_file_content(login_host: &str, login_port: u16) -> String {
        format!("[LoginServer]\nHost={login_host}:{login_port}\n")
    }

    pub fn reset_eqhost_backup(
        dir: &Path,
        login_host: &str,
        login_port: u16,
    ) -> Result<(), EqHostError> {
        Self::validate_eq_directory(dir)?;
        let backup = dir.join("eqhost.txt").with_extension("txt.bak");
        let content = Self::default_login_server_file_content(login_host, login_port);
        Self::prepare_eqhost_for_write(dir, &backup);
        Self::atomic_write(&backup, &content)?;
        Ok(())
    }

    pub fn has_active_proxy_line(text: &str, listen_host: &str, listen_port: u16) -> bool {
        let client_host = Self::eqhost_client_host(listen_host);
        let expected = Self::proxy_line(client_host, listen_port);
        let localhost_line = if client_host == "127.0.0.1" {
            Some(Self::proxy_line("localhost", listen_port))
        } else {
            None
        };
        text.lines().map(str::trim).any(|line| {
            line.eq_ignore_ascii_case(&expected)
                || localhost_line
                    .as_ref()
                    .is_some_and(|alt| line.eq_ignore_ascii_case(alt))
        })
    }

    /// True when eqhost.txt has exactly one active Host line pointing at the proxy.
    pub fn is_proxy_enabled_in_directory(dir: &Path, listen_host: &str, listen_port: u16) -> bool {
        Self::read_eqhost(dir).is_ok_and(|text| {
            let mut active = hosts(text.as_bytes());
            active
                .next()
                .is_some_and(|line| Self::has_active_proxy_line(line, listen_host, listen_port))
                && active.next().is_none()
        })
    }

    // Copy unaffected lines byte for byte, including their original endings.
    fn direct_content(
        bytes: &[u8],
        backup: Option<&HostFile>,
        proxy: impl Fn(&str) -> bool,
        login_host: &str,
        login_port: u16,
    ) -> Vec<u8> {
        let mut replacement = if hosts(bytes).any(|line| !proxy(line)) {
            None
        } else {
            let direct = backup.and_then(|saved| {
                hosts(&saved.bytes)
                    .filter(|line| !proxy(line))
                    .min_by_key(|line| loopback(line))
            });
            Some(direct.map_or_else(|| Self::proxy_line(login_host, login_port), str::to_owned))
        };

        let body = body(bytes);
        let marker_len = bytes.len() - body.len();
        let mut result = bytes[..marker_len].to_vec();
        let mut section = None;
        for line in body.split_inclusive(|&b| b == b'\n') {
            let text = setting(line).unwrap_or_default();
            if proxy(text) {
                if let Some(host) = replacement.take() {
                    result.extend_from_slice(host.as_bytes());
                    if line.ends_with(b"\r\n") {
                        result.extend_from_slice(b"\r\n");
                    } else if line.ends_with(b"\n") {
                        result.push(b'\n');
                    }
                }
            } else {
                result.extend_from_slice(line);
                if text.eq_ignore_ascii_case("[LoginServer]") && section.is_none() {
                    section = Some(result.len());
                }
            }
        }
        // An empty file or comments alone still need a working login server.
        if let Some(host) = replacement {
            let ending = if body.windows(2).any(|pair| pair == b"\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let at = section.unwrap_or(result.len());
            let pad = if at > marker_len && result[at - 1] != b'\n' {
                ending
            } else {
                ""
            };
            let header = if section.is_none() {
                format!("[LoginServer]{ending}")
            } else {
                String::new()
            };
            let insert = format!("{pad}{header}{host}{ending}");
            result.splice(at..at, insert.bytes());
        }
        result
    }

    pub fn enable_proxy(
        dir: &Path,
        listen_host: &str,
        listen_port: u16,
        login_host: &str,
        login_port: u16,
    ) -> Result<(), EqHostError> {
        Self::validate_eq_directory(dir)?;
        Self::set_proxy(dir, listen_host, listen_port, login_host, login_port, true)
    }

    pub fn disable_proxy(
        dir: &Path,
        listen_host: &str,
        listen_port: u16,
        login_host: &str,
        login_port: u16,
    ) -> Result<(), EqHostError> {
        Self::set_proxy(dir, listen_host, listen_port, login_host, login_port, false)
    }

    fn set_proxy(
        dir: &Path,
        listen_host: &str,
        listen_port: u16,
        login_host: &str,
        login_port: u16,
        enable: bool,
    ) -> Result<(), EqHostError> {
        let path = dir.join("eqhost.txt");
        let backup = path.with_extension("txt.bak");
        let current = HostFile::read(&path)?;
        let saved = HostFile::read(&backup)?;
        let proxy = Self::proxy_file_content(listen_host, listen_port);
        let listener = |line: &str| Self::has_active_proxy_line(line, listen_host, listen_port);
        let source = HostFile::preferred(current.as_ref(), saved.as_ref(), &proxy, listener);
        let direct = match source {
            Some(text) => {
                Self::direct_content(text, saved.as_ref(), listener, login_host, login_port)
            }
            None if enable => {
                Self::default_login_server_file_content(login_host, login_port).into_bytes()
            }
            None => return Ok(()),
        };

        if enable {
            if saved.as_ref().is_none_or(|file| file.bytes != direct) {
                Self::prepare_eqhost_for_write(dir, &backup);
                Self::atomic_write(&backup, &direct)?;
            }
            Self::prepare_eqhost_for_write(dir, &path);
            Self::atomic_write(&path, &proxy)?;
        } else {
            if current.as_ref().is_none_or(|file| file.bytes != direct) {
                Self::prepare_eqhost_for_write(dir, &path);
                Self::atomic_write(&path, &direct)?;
            }
            if saved.is_some() {
                std::fs::remove_file(&backup)?;
            }
        }
        Ok(())
    }

    /// Restore eqhost.txt from the backup file. Errors when no backup exists.
    pub fn restore_from_backup(dir: &Path) -> Result<(), EqHostError> {
        Self::validate_eq_directory(dir)?;
        let path = dir.join("eqhost.txt");
        let backup = path.with_extension("txt.bak");
        if !backup.is_file() {
            return Err(EqHostError::MissingBackup);
        }
        Self::prepare_eqhost_for_write(dir, &path);
        std::fs::copy(&backup, &path)?;
        let _ = std::fs::remove_file(&backup);
        Ok(())
    }

    fn prepare_eqhost_for_write(dir: &Path, eqhost_path: &Path) {
        eq_config::try_clear_readonly(dir);
        if eqhost_path.is_file() {
            eq_config::try_clear_readonly(eqhost_path);
        }
    }

    fn atomic_write(path: &Path, content: impl AsRef<[u8]>) -> Result<(), EqHostError> {
        let tmp = path.with_extension("txt.tmp");
        std::fs::write(&tmp, content)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn test_dir() -> TempDir {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("eqgame.exe"), b"").unwrap();
        dir
    }

    const PROXY: &str = "[LoginServer]\nHost=127.0.0.1:6790\n";
    const OLD: &str = "# original\n[LoginServer]\nHost=old.example:6001\n";
    const EDIT: &str = "[LoginServer]\r\n# updated\r\nHost=new.example:6002";

    fn files(current: &str, backup: &str, seconds: u64) -> TempDir {
        let dir = test_dir();
        for (name, text, age) in [
            ("eqhost.txt", current, seconds),
            ("eqhost.txt.bak", backup, 10),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + age);
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(time)
                .unwrap();
        }
        dir
    }

    fn disable(dir: &TempDir) -> Result<(), EqHostError> {
        EqHostWriter::disable_proxy(dir.path(), "127.0.0.1", 6790, "login.example", 6000)
    }

    fn assert_restored(dir: &TempDir, expected: &str) {
        assert_eq!(
            std::fs::read(dir.path().join("eqhost.txt")).unwrap(),
            expected.as_bytes()
        );
        assert!(!dir.path().join("eqhost.txt.bak").exists());
    }

    #[test]
    fn automatic_restore_keeps_a_newer_direct_file_and_favors_edits_on_a_tie() {
        for seconds in [20, 10] {
            let dir = files(EDIT, OLD, seconds);
            disable(&dir).unwrap();
            assert_restored(&dir, EDIT);
        }
    }

    #[test]
    fn enabling_with_an_old_backup_keeps_the_new_direct_server_across_a_cycle() {
        let dir = files(EDIT, OLD, 20);
        EqHostWriter::enable_proxy(dir.path(), "127.0.0.1", 6790, "login.example", 6000).unwrap();
        assert_eq!(EqHostWriter::read_eqhost(dir.path()).unwrap(), PROXY);
        disable(&dir).unwrap();
        assert_restored(&dir, EDIT);
    }

    #[test]
    fn enable_does_not_save_an_older_listener_over_the_players_server() {
        for host in ["127.0.0.1", "localhost"] {
            let dir = files(&EqHostWriter::proxy_file_content(host, 5998), OLD, 20);
            EqHostWriter::enable_proxy(dir.path(), "127.0.0.1", 6998, "login.example", 6000)
                .unwrap();
            assert_eq!(
                EqHostWriter::read_eqhost(dir.path()).unwrap(),
                EqHostWriter::proxy_file_content("127.0.0.1", 6998)
            );
            assert_eq!(
                std::fs::read(dir.path().join("eqhost.txt.bak")).unwrap(),
                OLD.as_bytes()
            );
            EqHostWriter::disable_proxy(dir.path(), "127.0.0.1", 6998, "login.example", 6000)
                .unwrap();
            assert_restored(&dir, OLD);
        }
    }

    #[test]
    fn disable_restores_the_backup_over_loopback_hosts_on_other_ports() {
        for body in [
            "[LoginServer]\nHost=localhost:5998\n",
            "Host=127.0.0.1:5998\n",
            "\u{feff}# Host=other.example:5998\r\nHost=127.0.0.1:6790\r\nhOsT=LOCALHOST:6791\r\n",
        ] {
            let dir = files(body, OLD, 20);
            disable(&dir).unwrap();
            assert_restored(&dir, OLD);
        }
    }

    #[test]
    fn preserve_legacy_comment_bytes_while_removing_the_listener() {
        let original = b"[LoginServer]\r\n; caf\xe9\r\nHost=old.example:6001\r\n";
        let dir = test_dir();
        let path = dir.path().join("eqhost.txt");
        std::fs::write(&path, original).unwrap();
        EqHostWriter::enable_proxy(dir.path(), "127.0.0.1", 6790, "login.example", 6000).unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("eqhost.txt.bak")).unwrap(),
            original
        );
        assert_eq!(std::fs::read(&path).unwrap(), PROXY.as_bytes());
        disable(&dir).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let edited = b"# caf\xe9\nHost=localhost:6790\nHost=edit.example:6001";
        std::fs::write(&path, edited).unwrap();
        disable(&dir).unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"# caf\xe9\nHost=edit.example:6001"
        );
    }

    #[test]
    fn keep_newer_lines_and_remove_only_the_active_proxy_endpoint() {
        let edited = "\u{feff}[LoginServer]\r\n# Host=127.0.0.1:6790\r\n \
            hOsT=LOCALHOST:6790 \r\nHost=127.0.0.1:6791\r\nHost=127.0.0.1:6790\r\nHost=other.example:6800\r\nOther=kept";
        let dir = files(edited, OLD, 20);
        disable(&dir).unwrap();
        assert_restored(
            &dir,
            "\u{feff}[LoginServer]\r\n# Host=127.0.0.1:6790\r\nHost=127.0.0.1:6791\r\nHost=other.example:6800\r\nOther=kept",
        );
    }

    #[test]
    fn an_edited_listener_does_not_take_another_loopback_over_a_direct_server() {
        let dir = files(
            "# keep\nHost=localhost:6790\n",
            "Host=localhost:5998\nHost=real.example:6001\n",
            20,
        );
        disable(&dir).unwrap();
        assert_restored(&dir, "# keep\nHost=real.example:6001\n");
    }

    #[test]
    fn keep_new_comments_when_the_only_active_server_is_the_proxy() {
        let dir = files(
            "# new\r\n[LoginServer]\r\nHost=127.0.0.1:6790\r\nReserved=1",
            OLD,
            20,
        );
        disable(&dir).unwrap();
        assert_restored(
            &dir,
            "# new\r\n[LoginServer]\r\nHost=old.example:6001\r\nReserved=1",
        );
    }

    #[test]
    fn an_untouched_proxy_or_an_older_file_still_restores_the_backup() {
        for (body, seconds) in [(PROXY, 20), (PROXY, 10), (EDIT, 0)] {
            let dir = files(body, OLD, seconds);
            disable(&dir).unwrap();
            assert_restored(&dir, OLD);
        }
    }

    #[test]
    fn restore_does_not_reinstate_the_proxy_from_an_old_mixed_backup() {
        let dir = files(PROXY, &format!("{OLD}Host=localhost:6790\n"), 20);
        disable(&dir).unwrap();
        assert_restored(&dir, OLD);
    }

    #[test]
    fn an_explicit_restore_takes_the_backup_even_over_newer_edits() {
        let dir = files(EDIT, OLD, 20);
        EqHostWriter::restore_from_backup(dir.path()).unwrap();
        assert_restored(&dir, OLD);
    }

    #[test]
    fn a_mixed_file_without_a_backup_keeps_the_other_host() {
        let dir = test_dir();
        EqHostWriter::write_eqhost(dir.path(), &format!("{PROXY}Host=other.example:6991\n"))
            .unwrap();
        disable(&dir).unwrap();
        assert_restored(&dir, "[LoginServer]\nHost=other.example:6991\n");
    }

    #[test]
    fn an_unreadable_backup_cannot_be_mistaken_for_a_missing_backup() {
        let dir = test_dir();
        EqHostWriter::write_eqhost(dir.path(), PROXY).unwrap();
        std::fs::create_dir(dir.path().join("eqhost.txt.bak")).unwrap();
        assert!(disable(&dir).is_err());
        assert_eq!(EqHostWriter::read_eqhost(dir.path()).unwrap(), PROXY);
        assert!(dir.path().join("eqhost.txt.bak").is_dir());
    }

    #[test]
    fn first_enable_keeps_comments_and_supplies_a_missing_direct_host() {
        for (original, expected) in [
            ("", "[LoginServer]\nHost=login.example:6000\n"),
            ("# keep", "# keep\n[LoginServer]\nHost=login.example:6000\n"),
            (
                "[LoginServer]\r\n# keep\r\n[Other]\r\n",
                "[LoginServer]\r\nHost=login.example:6000\r\n# keep\r\n[Other]\r\n",
            ),
        ] {
            let dir = test_dir();
            EqHostWriter::write_eqhost(dir.path(), original).unwrap();
            EqHostWriter::enable_proxy(dir.path(), "127.0.0.1", 6790, "login.example", 6000)
                .unwrap();
            disable(&dir).unwrap();
            assert_restored(&dir, expected);
        }
    }

    #[test]
    fn unavailable_modification_times_favor_edits_but_not_the_generated_file() {
        let saved = HostFile {
            bytes: OLD.into(),
            modified: None,
        };
        for (body, expected) in [(PROXY, OLD), (EDIT, EDIT)] {
            let current = HostFile {
                bytes: body.into(),
                modified: None,
            };
            assert_eq!(
                HostFile::preferred(Some(&current), Some(&saved), PROXY, |line| {
                    EqHostWriter::has_active_proxy_line(line, "127.0.0.1", 6790)
                }),
                Some(expected.as_bytes())
            );
        }
    }

    #[test]
    fn a_failed_replacement_keeps_the_backup_available() {
        let dir = files(PROXY, OLD, 20);
        std::fs::create_dir(dir.path().join("eqhost.txt.tmp")).unwrap();
        assert!(disable(&dir).is_err());
        assert_eq!(EqHostWriter::read_eqhost(dir.path()).unwrap(), PROXY);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("eqhost.txt.bak")).unwrap(),
            OLD
        );
    }

    #[test]
    fn unreadable_text_does_not_replace_either_file() {
        for (current, backup) in [
            (EDIT.as_bytes(), &[0xff][..]),
            (&[0xff][..], OLD.as_bytes()),
        ] {
            let dir = test_dir();
            let path = dir.path().join("eqhost.txt");
            let saved = dir.path().join("eqhost.txt.bak");
            std::fs::write(&path, current).unwrap();
            std::fs::write(&saved, backup).unwrap();
            assert!(EqHostWriter::enable_proxy(
                dir.path(),
                "127.0.0.1",
                6790,
                "login.example",
                6000
            )
            .is_err());
            assert!(disable(&dir).is_err());
            assert_eq!(std::fs::read(path).unwrap(), current);
            assert_eq!(std::fs::read(saved).unwrap(), backup);
        }
    }

    #[test]
    fn disable_without_backup_writes_default_login_server() {
        let dir = test_dir();
        EqHostWriter::write_eqhost(dir.path(), "[LoginServer]\nHost=127.0.0.1:5998\n").unwrap();
        EqHostWriter::disable_proxy(dir.path(), "127.0.0.1", 5998, "login.eqemulator.net", 5998)
            .unwrap();
        let text = EqHostWriter::read_eqhost(dir.path()).unwrap();
        assert_eq!(text, "[LoginServer]\nHost=login.eqemulator.net:5998\n");
        assert!(!dir.path().join("eqhost.txt.bak").exists());
    }

    #[test]
    fn enable_over_proxy_only_file_backs_up_synthetic_default() {
        let dir = test_dir();
        EqHostWriter::write_eqhost(dir.path(), "[LoginServer]\nHost=127.0.0.1:5998\n").unwrap();
        EqHostWriter::enable_proxy(dir.path(), "127.0.0.1", 5998, "login.eqemulator.net", 5998)
            .unwrap();
        let backup = std::fs::read_to_string(dir.path().join("eqhost.txt.bak")).unwrap();
        assert_eq!(backup, "[LoginServer]\nHost=login.eqemulator.net:5998\n");
    }

    #[test]
    fn restore_from_backup_errors_when_missing() {
        let dir = test_dir();
        let err = EqHostWriter::restore_from_backup(dir.path()).unwrap_err();
        assert!(matches!(err, EqHostError::MissingBackup));
    }

    #[test]
    fn mixed_host_lines_are_not_using_proxy() {
        let dir = test_dir();
        EqHostWriter::write_eqhost(
            dir.path(),
            "[LoginServer]\nHost=127.0.0.1:5998\nHost=login.eqemulator.net:5998\n",
        )
        .unwrap();
        assert!(!EqHostWriter::is_proxy_enabled_in_directory(
            dir.path(),
            "127.0.0.1",
            5998
        ));
    }
}
