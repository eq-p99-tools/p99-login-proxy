use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::RwLock;
use std::time::Duration;

use notify_debouncer_mini::{new_debouncer, DebounceEventResult, DebouncedEventKind};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::websocket::SsoClient;

/// Whether the SSO backend and the local list know a character, given its
/// lowercase name.
pub(crate) fn character_is_tracked(
    char_lc: &str,
    sso: Option<&SsoClient>,
    local_character_names: &RwLock<HashSet<String>>,
) -> (bool, bool) {
    let in_sso = sso.is_some_and(|client| {
        client
            .cache()
            .try_read()
            .is_ok_and(|cache| cache.characters_cached.contains(char_lc))
    });
    let in_local = local_character_names
        .read()
        .is_ok_and(|names| names.contains(char_lc));
    (in_sso, in_local)
}

/// `notify-debouncer-mini` emits `AnyContinuous` while events for a path are
/// still arriving, then `Any` once the path has been quiet for the debounce
/// interval. A file that is read as a whole should be logged and read once,
/// after the write. The enum is non-exhaustive, so any future in-progress kind
/// is dropped the same way.
pub(crate) fn is_finished_write(kind: DebouncedEventKind) -> bool {
    matches!(kind, DebouncedEventKind::Any)
}

pub struct WatcherHandle {
    cancel: CancellationToken,
}

impl WatcherHandle {
    /// Sends the path of every changed file, for the kinds of event that
    /// `wanted` accepts.
    pub fn start(
        paths: Vec<PathBuf>,
        wanted: fn(DebouncedEventKind) -> bool,
        event_tx: mpsc::Sender<PathBuf>,
        cancel: CancellationToken,
    ) -> Self {
        let child = cancel.child_token();
        tokio::spawn(async move {
            let (debounce_tx, mut debounce_rx) = mpsc::channel::<DebounceEventResult>(32);
            let mut debouncer = match new_debouncer(Duration::from_millis(250), move |res| {
                let _ = debounce_tx.blocking_send(res);
            }) {
                Ok(d) => d,
                Err(e) => {
                    warn!("watcher debouncer init failed: {e}");
                    return;
                }
            };
            for path in &paths {
                if let Err(e) = debouncer
                    .watcher()
                    .watch(path, notify::RecursiveMode::NonRecursive)
                {
                    warn!("watch {path:?} failed: {e}");
                }
            }
            loop {
                tokio::select! {
                    _ = child.cancelled() => break,
                    msg = debounce_rx.recv() => {
                        if let Some(Ok(events)) = msg {
                            for ev in events {
                                if wanted(ev.kind) {
                                    let _ = event_tx.send(ev.path).await;
                                }
                            }
                        }
                    }
                }
            }
        });
        Self { cancel }
    }

    pub fn stop(self) {
        self.cancel.cancel();
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use notify_debouncer_mini::{DebouncedEvent, DebouncedEventKind};
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    use super::{is_finished_write, WatcherHandle};

    fn event(name: &str, kind: DebouncedEventKind) -> DebouncedEvent {
        DebouncedEvent::new(PathBuf::from(name), kind)
    }

    fn finished_paths(events: &[DebouncedEvent]) -> Vec<&Path> {
        events
            .iter()
            .filter(|ev| is_finished_write(ev.kind))
            .map(|ev| ev.path.as_path())
            .collect()
    }

    #[tokio::test]
    async fn a_file_can_be_reported_while_it_is_being_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eqlog_Hero_P1999Green.txt");
        let (tx, mut reported) = mpsc::channel(64);
        let dirs = vec![dir.path().to_path_buf()];
        let _watcher = WatcherHandle::start(dirs, |_| true, tx, CancellationToken::new());
        let writing = async {
            for _ in 0..500 {
                // Windows reports a write only once the file is closed.
                let mut log = std::fs::File::options();
                let mut log = log.create(true).append(true).open(&path).unwrap();
                log.write_all(b"You slash a giant for 40 points of damage.\r\n")
                    .unwrap();
                drop(log);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            path = reported.recv() => {
                assert_eq!(path.unwrap().extension(), Some("txt".as_ref()));
            }
            () = writing => panic!("nothing reported while the file was being written"),
        }
    }

    #[test]
    fn in_progress_events_are_dropped() {
        let events = [
            event("Domiago-Inventory.txt", DebouncedEventKind::AnyContinuous),
            event("Domiago-Spellbook.txt", DebouncedEventKind::AnyContinuous),
        ];
        assert!(finished_paths(&events).is_empty());
    }

    #[test]
    fn a_lone_finished_write_is_kept() {
        let events = [event("Domiago-Inventory.txt", DebouncedEventKind::Any)];
        assert_eq!(
            finished_paths(&events),
            [Path::new("Domiago-Inventory.txt")]
        );
    }

    #[test]
    fn only_the_finished_write_is_kept_when_both_kinds_arrive() {
        let events = [
            event("Domiago-Inventory.txt", DebouncedEventKind::AnyContinuous),
            event("Domiago-Spellbook.txt", DebouncedEventKind::Any),
        ];
        assert_eq!(
            finished_paths(&events),
            [Path::new("Domiago-Spellbook.txt")]
        );
    }
}
