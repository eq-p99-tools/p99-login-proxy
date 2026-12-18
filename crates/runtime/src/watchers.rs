use std::path::PathBuf;
use std::time::Duration;

use notify_debouncer_mini::{new_debouncer, DebounceEventResult, DebouncedEventKind};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::warn;

/// `notify-debouncer-mini` emits `AnyContinuous` while events for a path are
/// still arriving, then `Any` once the path has been quiet for the debounce
/// interval. Only the finished write should be logged and read. The enum is
/// non-exhaustive, so any future in-progress kind is dropped the same way.
fn is_finished_write(kind: DebouncedEventKind) -> bool {
    matches!(kind, DebouncedEventKind::Any)
}

pub struct WatcherHandle {
    cancel: CancellationToken,
}

impl WatcherHandle {
    pub fn start(
        paths: Vec<PathBuf>,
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
                                if is_finished_write(ev.kind) {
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
    use std::path::{Path, PathBuf};

    use notify_debouncer_mini::{DebouncedEvent, DebouncedEventKind};

    use super::is_finished_write;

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
