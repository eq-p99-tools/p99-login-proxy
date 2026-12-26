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
    text: String,
    modified: Option<std::time::SystemTime>,
}

impl HostFile {
    fn read(path: &Path) -> Result<Option<Self>, EqHostError> {
        use std::io::Read;

        let mut file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        let modified = file.metadata().and_then(|m| m.modified()).ok();
        Ok(Some(Self { text, modified }))
    }

    // Enabling writes the proxy file last. Its timestamp alone cannot
    // establish that someone edited it. Never discard edits on a tie or
    // when either timestamp is unavailable.
    fn preferred<'a>(
        current: Option<&'a Self>,
        backup: Option<&'a Self>,
        generated: &str,
    ) -> Option<&'a str> {
        match (current, backup) {
            (Some(file), Some(saved))
                if file.text == generated
                    || matches!((file.modified, saved.modified), (Some(a), Some(b)) if a < b) =>
            {
                Some(&saved.text)
            }
            (Some(file), _) => Some(&file.text),
            (None, saved) => saved.map(|file| file.text.as_str()),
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

    /// True when any uncommented ``Host=`` line is not the proxy address.
    fn has_active_non_proxy_host(text: &str, listen_host: &str, listen_port: u16) -> bool {
        text.lines().map(str::trim).any(|line| {
            if line.is_empty() || line.starts_with('#') {
                return false;
            }
            let lower = line.to_lowercase();
            lower.starts_with("host=")
                && !Self::has_active_proxy_line(line, listen_host, listen_port)
        })
    }

    fn active_host_lines(text: &str) -> Vec<String> {
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter(|line| line.to_lowercase().starts_with("host="))
            .map(str::to_string)
            .collect()
    }

    /// True when eqhost.txt has exactly one active ``Host=`` line and it points at the proxy.
    pub fn is_proxy_enabled_in_directory(dir: &Path, listen_host: &str, listen_port: u16) -> bool {
        Self::read_eqhost(dir)
            .map(|text| {
                let active = Self::active_host_lines(&text);
                active.len() == 1
                    && Self::has_active_proxy_line(&active[0], listen_host, listen_port)
            })
            .unwrap_or(false)
    }

    // Keep unrelated lines, including comments, their line endings and the
    // UTF-8 marker. If this is the only host, put a direct host in its place.
    fn direct_content(
        text: &str,
        backup: Option<&HostFile>,
        listen_host: &str,
        listen_port: u16,
        login_host: &str,
        login_port: u16,
    ) -> String {
        let (marker, body) = text
            .strip_prefix('\u{feff}')
            .map_or(("", text), |s| ("\u{feff}", s));
        let proxy = |line: &str| Self::has_active_proxy_line(line, listen_host, listen_port);
        let mut replacement = if Self::has_active_non_proxy_host(body, listen_host, listen_port) {
            None
        } else {
            let direct = backup.and_then(|saved| {
                Self::active_host_lines(saved.text.trim_start_matches('\u{feff}'))
                    .into_iter()
                    .find(|line| !proxy(line))
            });
            Some(direct.unwrap_or_else(|| Self::proxy_line(login_host, login_port)))
        };

        let mut result = String::from(marker);
        for line in body.split_inclusive('\n') {
            if !proxy(line) {
                result.push_str(line);
            } else if let Some(host) = replacement.take() {
                result.push_str(&host);
                result.push_str(&line[line.trim_end_matches(['\r', '\n']).len()..]);
            }
        }
        // An empty file or comments alone still need a working login server.
        if let Some(host) = replacement {
            let ending = if body.contains("\r\n") { "\r\n" } else { "\n" };
            let mut at = marker.len();
            for line in body.split_inclusive('\n') {
                at += line.len();
                if line.trim().eq_ignore_ascii_case("[LoginServer]") {
                    if !line.ends_with('\n') {
                        result.push_str(ending);
                        at += ending.len();
                    }
                    result.insert_str(at, &format!("{host}{ending}"));
                    return result;
                }
            }
            if !body.is_empty() && !body.ends_with('\n') {
                result.push_str(ending);
            }
            result.push_str(&format!("[LoginServer]{ending}{host}{ending}"));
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
        let source = HostFile::preferred(current.as_ref(), saved.as_ref(), &proxy);
        let direct = match source {
            Some(text) => Self::direct_content(
                text,
                saved.as_ref(),
                listen_host,
                listen_port,
                login_host,
                login_port,
            ),
            None if enable => Self::default_login_server_file_content(login_host, login_port),
            None => return Ok(()),
        };

        if enable {
            if saved.as_ref().is_none_or(|file| file.text != direct) {
                Self::prepare_eqhost_for_write(dir, &backup);
                Self::atomic_write(&backup, &direct)?;
            }
            Self::prepare_eqhost_for_write(dir, &path);
            Self::atomic_write(&path, &proxy)?;
        } else {
            if current.as_ref().is_none_or(|file| file.text != direct) {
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

    fn atomic_write(path: &Path, content: &str) -> Result<(), EqHostError> {
        let tmp = path.with_extension("txt.tmp");
        std::fs::write(&tmp, content.as_bytes())?;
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
            hOsT=LOCALHOST:6790 \r\nHost=127.0.0.1:6791\r\nHost=127.0.0.1:6790\r\nOther=kept";
        let dir = files(edited, OLD, 20);
        disable(&dir).unwrap();
        assert_restored(
            &dir,
            "\u{feff}[LoginServer]\r\n# Host=127.0.0.1:6790\r\nHost=127.0.0.1:6791\r\nOther=kept",
        );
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
            text: OLD.into(),
            modified: None,
        };
        for (body, expected) in [(PROXY, OLD), (EDIT, EDIT)] {
            let current = HostFile {
                text: body.into(),
                modified: None,
            };
            assert_eq!(
                HostFile::preferred(Some(&current), Some(&saved), PROXY),
                Some(expected)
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
