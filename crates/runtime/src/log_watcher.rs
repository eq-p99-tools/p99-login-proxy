use std::collections::{HashMap, HashSet};
use std::fs::DirEntry;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use chrono::{Local, NaiveDateTime};
use proxy_core::{
    character_from_log_path, class_translate, is_raid_target, server_from_log_path,
    zone_to_zonekey, FactionHit, LogEventKind, LogPatterns,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::events::AppEvent;
use crate::proxy_stats::ProxyStatsTracker;
use crate::watchers::WatcherHandle;
use crate::websocket::SsoClient;

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(20);
const LOG_IDLE_SECS: u64 = 30;
/// A kill or turn-in logs all of its faction lines in the same second, but they
/// can arrive across several file reads; wait this long for more before sending.
const FACTION_FLUSH_DELAY: Duration = Duration::from_secs(1);
const FACTION_BATCH_MAX_HITS: usize = 50;
/// How much of a log to look through if it is new or got shorter. EQ writes far
/// less than this between two reads.
const REREAD_WINDOW: u64 = 1024 * 1024;

/// Faction hits one character logged within one log second, sent as a single
/// `faction_hits` message.
#[derive(Debug)]
struct FactionBatch {
    character: String,
    eq_log_time: String,
    hits: Vec<FactionHit>,
    flush_at: Instant,
}

/// Add a hit to the pending batch. Returns the previous batch when it is
/// complete (different character or log second, or full) and must be sent first.
fn push_faction_hit(
    batch: &mut Option<FactionBatch>,
    character: &str,
    eq_log_time: String,
    hit: FactionHit,
    now: Instant,
) -> Option<FactionBatch> {
    let done = batch.take_if(|b| {
        b.character != character
            || b.eq_log_time != eq_log_time
            || b.hits.len() >= FACTION_BATCH_MAX_HITS
    });
    let pending = batch.get_or_insert_with(|| FactionBatch {
        character: character.to_string(),
        eq_log_time,
        hits: Vec::new(),
        flush_at: now,
    });
    pending.hits.push(hit);
    pending.flush_at = now + FACTION_FLUSH_DELAY;
    done
}

async fn send_faction_batch(batch: Option<FactionBatch>, sso: Option<&SsoClient>) {
    let (Some(batch), Some(client)) = (batch, sso) else {
        return;
    };
    info!(
        character = %batch.character,
        hits = batch.hits.len(),
        "faction hits detected"
    );
    client
        .send_faction_hits(&batch.character, &batch.eq_log_time, &batch.hits)
        .await;
}

struct WatcherContext {
    sso: Option<SsoClient>,
    local_character_names: Arc<RwLock<HashSet<String>>>,
    stats: Arc<ProxyStatsTracker>,
    event_tx: mpsc::Sender<AppEvent>,
}

struct LineContext<'a> {
    watcher: &'a WatcherContext,
    current_zones: &'a mut HashMap<String, String>,
    patterns: &'a LogPatterns,
    faction_batch: &'a mut Option<FactionBatch>,
}

/// How far a log has been read.
#[derive(Debug, Default, PartialEq)]
struct Progress {
    /// `None` for a new log.
    offset: Option<u64>,
    /// Until the first fresh timestamp in a file discovered after startup.
    ignore_through: Option<NaiveDateTime>,
    /// The time of the last line before the current offset.
    newest: Option<NaiveDateTime>,
    /// Ignore older times while reading a replaced file, including when
    /// a tool restores the old lines across several writes.
    rereading: bool,
    /// Each distinct line of the last second, without its line ending.
    lines: HashMap<Vec<u8>, Occurrences>,
    bytes: u64,
}

#[derive(Debug, PartialEq)]
struct Occurrences {
    consumed: u64,
    remaining: u64,
}

impl Progress {
    fn new_log(started: NaiveDateTime) -> Self {
        Self {
            ignore_through: Some(started),
            ..Self::default()
        }
    }

    fn rewind(&mut self) {
        self.rereading = true;
        for count in self.lines.values_mut() {
            count.remaining = count.consumed;
        }
    }

    // EQ gives many lines the same timestamp. Only a copy already read
    // before this rewind can cancel a match, once per occurrence.
    fn accept(&mut self, time: NaiveDateTime, line: &[u8]) -> bool {
        if self.ignore_through.is_some_and(|start| time <= start) {
            return false;
        }
        self.ignore_through = None;
        if self.rereading && Some(time) < self.newest {
            return false;
        }
        if self.newest != Some(time) {
            self.newest = Some(time);
            self.rereading = false;
            self.lines.clear();
            self.bytes = 0;
        }
        if let Some(count) = self.lines.get_mut(line) {
            if count.remaining > 0 {
                count.remaining -= 1;
                return false;
            }
            count.consumed += 1;
        } else if self.bytes + line.len() as u64 <= REREAD_WINDOW {
            // Bound a pathological run of distinct messages with one time.
            // Without a remembered match prefer reporting to losing a line.
            self.bytes += line.len() as u64;
            self.lines.insert(
                line.to_vec(),
                Occurrences {
                    consumed: 1,
                    remaining: 0,
                },
            );
        }
        true
    }
}

/// The time after the weekday in `[Sat Nov 21 09:55:01 2026] You slash ...`
fn log_time(line: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(line.get(5..25)?, "%b %d %H:%M:%S %Y").ok()
}

pub struct EqLogWatcherHandle {
    cancel: CancellationToken,
}

impl EqLogWatcherHandle {
    pub fn start(
        logs_dir: PathBuf,
        sso: Option<SsoClient>,
        local_character_names: Arc<RwLock<HashSet<String>>>,
        stats: Arc<ProxyStatsTracker>,
        event_tx: mpsc::Sender<AppEvent>,
        parent_cancel: CancellationToken,
    ) -> Self {
        let cancel = parent_cancel.child_token();
        let child = cancel.child_token();
        let (event_tx_files, event_rx) = mpsc::channel(64);
        // In a raid fight EQ hardly ever stops writing, so don't wait for a pause.
        let _watcher = WatcherHandle::start(
            vec![logs_dir.clone()],
            |_| true,
            event_tx_files,
            child.clone(),
        );

        tokio::spawn(async move {
            let ctx = WatcherContext {
                sso,
                local_character_names,
                stats,
                event_tx,
            };
            run_watcher_loop(logs_dir, ctx, event_rx, child).await;
        });

        Self { cancel }
    }

    pub fn stop(self) {
        self.cancel.cancel();
    }
}

async fn run_watcher_loop(
    logs_dir: PathBuf,
    ctx: WatcherContext,
    mut file_events: mpsc::Receiver<PathBuf>,
    cancel: CancellationToken,
) {
    let patterns = LogPatterns::default();
    let started = Local::now().naive_local();
    let mut latest_log = find_latest_log(&logs_dir);
    let mut progress: HashMap<PathBuf, Progress> = logs_in(&logs_dir)
        .filter_map(|log| {
            let path = log.path();
            let end = seek_to_tail(&path, latest_log.as_ref() == Some(&path)).ok()?;
            Some((path, end))
        })
        .collect();
    let mut current_zones: HashMap<String, String> = HashMap::new();
    let mut faction_batch: Option<FactionBatch> = None;
    let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);

    if let Some(path) = &latest_log {
        info!(
            path = %path.display(),
            server = server_from_log_path(path).as_deref().unwrap_or("?"),
            sso_reporting = ctx.sso.as_ref().is_some_and(|c| c.reports_from_log(path)),
            "EQ log watcher tracking"
        );
        maybe_send_heartbeat(path, ctx.sso.as_ref(), ctx.stats.as_ref(), &ctx.event_tx).await;
    } else {
        warn!(dir = %logs_dir.display(), "no eqlog_*.txt files found");
    }

    loop {
        let faction_flush_at = faction_batch.as_ref().map(|b| b.flush_at);
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = async {
                match faction_flush_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                send_faction_batch(faction_batch.take(), ctx.sso.as_ref()).await;
            }
            _ = heartbeat.tick() => {
                if let Some(ref path) = latest_log {
                    maybe_send_heartbeat(path, ctx.sso.as_ref(), ctx.stats.as_ref(), &ctx.event_tx).await;
                }
            }
            ev = file_events.recv() => {
                if let Some(path) = ev {
                    if path.extension().and_then(|e| e.to_str()) == Some("txt") {
                        let new_latest = find_latest_log(&logs_dir);
                        // An archived file can be replaced by a longer one
                        // before the next change. Keep its comparison lines.
                        if new_latest.as_ref() != Some(&path) && matches!(path.try_exists(), Ok(false)) {
                            if let Some(old) = progress.get_mut(&path) {
                                old.offset = None;
                            }
                        }
                        if new_latest.as_ref() != latest_log.as_ref() {
                            send_faction_batch(faction_batch.take(), ctx.sso.as_ref()).await;
                            if let Some(ref p) = new_latest {
                                info!(
                                    path = %p.display(),
                                    server = server_from_log_path(p).as_deref().unwrap_or("?"),
                                    sso_reporting = ctx.sso.as_ref().is_some_and(|c| c.reports_from_log(p)),
                                    "switched EQ log file"
                                );
                                if let Some(character) = character_from_log_path(p) {
                                    let _ = ctx.event_tx
                                        .send(AppEvent::LogFileSwitched { character })
                                        .await;
                                }
                                maybe_send_heartbeat(
                                    p,
                                    ctx.sso.as_ref(),
                                    ctx.stats.as_ref(),
                                    &ctx.event_tx,
                                )
                                .await;
                            }
                            latest_log = new_latest;
                        }
                        if latest_log.as_ref() == Some(&path) {
                            // It wasn't there at the start. It can still hold old lines, if
                            // someone moved it here.
                            let progress = progress.entry(path.clone()).or_insert_with(|| Progress::new_log(started));
                            let line_ctx = LineContext {
                                watcher: &ctx,
                                current_zones: &mut current_zones,
                                patterns: &patterns,
                                faction_batch: &mut faction_batch,
                            };
                            read_new_lines(&path, progress, line_ctx).await;
                        }
                    }
                }
            }
        }
    }
    send_faction_batch(faction_batch.take(), ctx.sso.as_ref()).await;
    debug!("EQ log watcher stopped");
}

fn logs_in(logs_dir: &Path) -> impl Iterator<Item = DirEntry> {
    let entries = std::fs::read_dir(logs_dir).into_iter().flatten();
    entries.flatten().filter(|entry| {
        let name = entry.file_name();
        name.to_str()
            .is_some_and(|name| name.starts_with("eqlog_") && name.ends_with(".txt"))
    })
}

fn find_latest_log(logs_dir: &Path) -> Option<PathBuf> {
    logs_in(logs_dir)
        .filter_map(|log| Some((log.metadata().ok()?.modified().ok()?, log.path())))
        .max()
        .map(|(_, path)| path)
}

/// Where to start in a log that is already there: at its end, or after a login
/// just before that if it is being played. Logs grow to gigabytes, so this
/// reads only the end.
fn seek_to_tail(path: &Path, playing: bool) -> io::Result<Progress> {
    let mut file = std::fs::File::open(path)?;
    let len = file.seek(SeekFrom::End(0))?;
    let start = file.seek(SeekFrom::Start(
        len.saturating_sub(LogPatterns::TAIL_WINDOW as u64),
    ))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    if playing {
        tail.truncate(LogPatterns::tail_offset(&tail));
    }
    let offset = start + tail.len() as u64;
    // The short login search can start in the middle of the last
    // second. Only then look farther back, never past the reread window.
    let same_second = {
        let text = String::from_utf8_lossy(&tail);
        let mut times = text.lines().rev().filter_map(log_time);
        times
            .next()
            .is_some_and(|last| times.all(|time| time == last))
    };
    if start > 0 && same_second {
        let from = offset.saturating_sub(REREAD_WINDOW);
        file.seek(SeekFrom::Start(from))?;
        tail.clear();
        file.take(offset - from).read_to_end(&mut tail)?;
    }
    let mut progress = Progress {
        offset: Some(offset),
        ..Progress::default()
    };
    for bytes in log_lines(&tail).rev() {
        if let Some(time) = log_time(&String::from_utf8_lossy(bytes)) {
            if progress.newest.is_some_and(|last| last != time) {
                break;
            }
            progress.accept(time, bytes);
        }
    }
    Ok(progress)
}

fn log_lines(buf: &[u8]) -> impl DoubleEndedIterator<Item = &[u8]> {
    buf.split(|&b| b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
}

async fn read_new_lines(path: &Path, progress: &mut Progress, mut ctx: LineContext<'_>) {
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return;
    };
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let Ok(len) = file.seek(SeekFrom::End(0)).await else {
        return;
    };
    let known = progress.offset.filter(|offset| *offset <= len);
    let offset = known.unwrap_or_else(|| {
        // The log is new, was cleared or archived, or a tool removed old lines from it.
        progress.rewind();
        len.saturating_sub(REREAD_WINDOW)
    });
    if file.seek(SeekFrom::Start(offset)).await.is_err() {
        return;
    }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).await.is_err() {
        return;
    }
    // EQ may still be writing the last line. The next read gets all of it.
    buf.truncate(
        buf.iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |end| end + 1),
    );
    progress.offset = Some(offset + buf.len() as u64);

    let character = character_from_log_path(path).unwrap_or_default();
    let char_lc = character.to_lowercase();
    let reports_to_sso = ctx
        .watcher
        .sso
        .as_ref()
        .is_some_and(|client| client.reports_from_log(path));

    for bytes in log_lines(&buf) {
        let text = String::from_utf8_lossy(bytes);
        let line = text.trim_end();
        if line.is_empty() || log_time(line).is_some_and(|time| !progress.accept(time, bytes)) {
            continue;
        }
        handle_line(line, &character, &char_lc, reports_to_sso, &mut ctx).await;
    }
}

struct LocationUpdate {
    park: Option<String>,
    bind: Option<String>,
    level: Option<u32>,
    class: Option<String>,
    items: Option<HashMap<String, Value>>,
}

async fn send_location_update(
    character: &str,
    update: &LocationUpdate,
    in_sso: bool,
    in_local: bool,
    sso: Option<&SsoClient>,
    event_tx: &mpsc::Sender<AppEvent>,
) {
    if in_sso {
        if let Some(client) = sso {
            let items_json = update.items.as_ref().map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect::<serde_json::Map<String, Value>>()
            });
            client
                .send_update_location(
                    character,
                    update.park.as_deref(),
                    update.bind.as_deref(),
                    update.level,
                    items_json,
                )
                .await;
        }
    }
    if in_local {
        let _ = event_tx
            .send(AppEvent::LocalCharacterUpdate {
                name: character.to_string(),
                park: update.park.clone(),
                bind: update.bind.clone(),
                level: update.level.map(|l| l as i32),
                class: update.class.clone(),
                items: update.items.clone(),
            })
            .await;
    }
}

fn character_is_tracked(
    char_lc: &str,
    sso: Option<&SsoClient>,
    local_character_names: &Arc<RwLock<HashSet<String>>>,
) -> (bool, bool) {
    let in_sso = sso.is_some_and(|client| {
        client
            .cache()
            .try_read()
            .ok()
            .is_some_and(|g| g.characters_cached.contains(char_lc))
    });
    let in_local = local_character_names
        .read()
        .ok()
        .is_some_and(|names| names.contains(char_lc));
    (in_sso, in_local)
}

async fn handle_line(
    line: &str,
    character: &str,
    char_lc: &str,
    reports_to_sso: bool,
    ctx: &mut LineContext<'_>,
) {
    // Logs from servers outside the guild's report servers (e.g. a test
    // server) still update local characters but send nothing to the SSO backend.
    let sso = ctx.watcher.sso.as_ref().filter(|_| reports_to_sso);
    let (in_sso, in_local) = character_is_tracked(char_lc, sso, &ctx.watcher.local_character_names);
    if !in_sso && !in_local {
        return;
    }

    if let Some((eq_log_time, hit)) = ctx.patterns.faction_hit(line) {
        // Faction standing is tracked for SSO characters only.
        if in_sso && sso.is_some() {
            debug!(%character, faction = %hit.faction, direction = ?hit.direction, "faction hit");
            let done = push_faction_hit(
                ctx.faction_batch,
                character,
                eq_log_time,
                hit,
                Instant::now(),
            );
            send_faction_batch(done, sso).await;
        }
        return;
    }

    let event = ctx.patterns.classify(line);
    let event_tx = &ctx.watcher.event_tx;

    match event.kind {
        LogEventKind::ZoneEnter => {
            if let Some(zone) = event.zone.as_deref() {
                let zone_key = zone_to_zonekey(zone).unwrap_or_else(|| zone.to_lowercase());
                ctx.current_zones
                    .insert(char_lc.to_string(), zone_key.clone());
                info!(%character, zone_key, "zone enter");
                send_location_update(
                    character,
                    &LocationUpdate {
                        park: Some(zone_key),
                        bind: None,
                        level: None,
                        class: None,
                        items: None,
                    },
                    in_sso,
                    in_local,
                    sso,
                    event_tx,
                )
                .await;
            }
        }
        LogEventKind::WhoZone => {
            if let Some(zone) = event.zone.as_deref() {
                if zone == "EverQuest" {
                    return;
                }
                let zone_key = zone_to_zonekey(zone).unwrap_or_else(|| zone.to_lowercase());
                ctx.current_zones
                    .insert(char_lc.to_string(), zone_key.clone());
                info!(%character, zone_key, "zone from /who");
                send_location_update(
                    character,
                    &LocationUpdate {
                        park: Some(zone_key),
                        bind: None,
                        level: None,
                        class: None,
                        items: None,
                    },
                    in_sso,
                    in_local,
                    sso,
                    event_tx,
                )
                .await;
            }
        }
        LogEventKind::BindConfirm => {
            if let Some(zone_key) = ctx.current_zones.get(char_lc) {
                info!(%character, zone_key, "bind confirm");
                send_location_update(
                    character,
                    &LocationUpdate {
                        park: None,
                        bind: Some(zone_key.clone()),
                        level: None,
                        class: None,
                        items: None,
                    },
                    in_sso,
                    in_local,
                    sso,
                    event_tx,
                )
                .await;
            } else {
                warn!(%character, "bind detected but current zone is unknown");
            }
        }
        LogEventKind::CharinfoBind => {
            if let Some(zone) = event.zone.as_deref() {
                let zone_key = zone_to_zonekey(zone).unwrap_or_else(|| zone.to_lowercase());
                info!(%character, zone_key, "bound zone from /charinfo");
                send_location_update(
                    character,
                    &LocationUpdate {
                        park: None,
                        bind: Some(zone_key),
                        level: None,
                        class: None,
                        items: None,
                    },
                    in_sso,
                    in_local,
                    sso,
                    event_tx,
                )
                .await;
            }
        }
        LogEventKind::WhoSelf => {
            let Some(who_name) = event.character.as_deref() else {
                return;
            };
            if !who_name.eq_ignore_ascii_case(character) {
                return;
            }
            let level = event.level;
            if let Some(level) = level {
                info!(%character, level, "level from /who");
                send_location_update(
                    character,
                    &LocationUpdate {
                        park: None,
                        bind: None,
                        level: Some(level),
                        class: None,
                        items: None,
                    },
                    in_sso,
                    in_local,
                    sso,
                    event_tx,
                )
                .await;
            }
            if in_local {
                if let Some(raw_class) = event.class_name.as_deref() {
                    if let Some(resolved) = class_translate::resolve_class(raw_class) {
                        info!(%character, %resolved, "class from /who");
                        send_location_update(
                            character,
                            &LocationUpdate {
                                park: None,
                                bind: None,
                                level: None,
                                class: Some(resolved),
                                items: None,
                            },
                            false,
                            true,
                            sso,
                            event_tx,
                        )
                        .await;
                    }
                }
            }
        }
        LogEventKind::LevelUp => {
            if let Some(level) = event.level {
                info!(%character, level, "level up");
                send_location_update(
                    character,
                    &LocationUpdate {
                        park: None,
                        bind: None,
                        level: Some(level),
                        class: None,
                        items: None,
                    },
                    in_sso,
                    in_local,
                    sso,
                    event_tx,
                )
                .await;
            }
        }
        LogEventKind::VeliumVapors => {
            info!(%character, "Vial of Velium Vapors used");
            let mut items = HashMap::new();
            items.insert("thurg".to_string(), json!(false));
            send_location_update(
                character,
                &LocationUpdate {
                    park: None,
                    bind: None,
                    level: None,
                    class: None,
                    items: Some(items),
                },
                in_sso,
                in_local,
                sso,
                event_tx,
            )
            .await;
        }
        LogEventKind::Fte => {
            if let (Some(mob), Some(player), Some(time)) = (
                event.mob.as_deref(),
                event.player.as_deref(),
                event.eq_log_time.as_deref(),
            ) {
                if let Some(client) = sso {
                    info!(%character, mob, player, "FTE detected");
                    client.send_fte(mob, player, character, time).await;
                }
            }
        }
        LogEventKind::YouSlain | LogEventKind::MobKill => {
            if let (Some(mob), Some(time)) = (event.mob.as_deref(), event.eq_log_time.as_deref()) {
                if is_raid_target(mob) {
                    if let Some(client) = sso {
                        info!(%character, mob, "raid target slain");
                        client.send_mob_death(mob, time, character).await;
                    }
                }
            }
        }
        _ => {}
    }
}

async fn maybe_send_heartbeat(
    path: &Path,
    sso: Option<&SsoClient>,
    stats: &ProxyStatsTracker,
    event_tx: &mpsc::Sender<AppEvent>,
) {
    let Some(client) = sso else {
        return;
    };
    if !client.is_connected() || !client.reports_from_log(path) {
        return;
    }
    let Some(character) = character_from_log_path(path) else {
        return;
    };
    let char_lc = character.to_lowercase();
    let tracked = client
        .cache()
        .try_read()
        .ok()
        .is_some_and(|g| g.characters_cached.contains(&char_lc));
    if !tracked {
        return;
    }
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    let Ok(modified) = meta.modified() else {
        return;
    };
    let Ok(age) = SystemTime::now().duration_since(modified) else {
        return;
    };
    if age > Duration::from_secs(LOG_IDLE_SECS) {
        return;
    }
    client.send_heartbeat(&character).await;
    stats.record_heartbeat(&character);
    let _ = event_tx.send(AppEvent::StatsDirty).await;
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn local_only_character_is_tracked_for_fte() {
        use std::collections::HashSet;
        use std::sync::{Arc, RwLock};

        use proxy_core::logs::{LogEventKind, LogPatterns};
        use secrecy::SecretString;
        use serde_json::json;

        use crate::websocket::{SsoClient, SsoClientConfig};

        let client = SsoClient::new(
            SsoClientConfig {
                api_url: "https://example.test".into(),
                backend_name: "test".into(),
                client_version: "1".into(),
                verify_tls: true,
                ca_bundle: proxy_core::SsoCaBundleMode::System,
                timeout_secs: 5,
                client_settings: json!({}),
            },
            SecretString::from("token"),
        );
        let mut names = HashSet::new();
        names.insert("hero".to_string());
        let local = Arc::new(RwLock::new(names));
        let (in_sso, in_local) = character_is_tracked("hero", Some(&client), &local);
        assert!(!in_sso);
        assert!(in_local);

        let patterns = LogPatterns::default();
        let event = patterns.classify("[Wed Jul 30 12:00:00 2026] SomeMob engages Hero!");
        assert_eq!(event.kind, LogEventKind::Fte);
        assert!(
            in_sso || in_local,
            "local-only characters should reach FTE handling when SSO is connected"
        );
    }

    const HERO: &str = "eqlog_Hero_P1999Green.txt";
    const OTHER: &str = "eqlog_Other_P1999Green.txt";
    const KAEL: &str = "[Sat Nov 21 09:55:01 2026] You have entered Kael Drakkel.\r\n";
    const COMMONS: &str = "[Sat Nov 21 09:58:12 2026] You have entered East Commonlands.\r\n";
    const NEKTULOS: &str = "[Sat Nov 21 10:02:40 2026] You have entered Nektulos Forest.\r\n";

    /// A log and its reader. Reports the zones that the character entered.
    struct Reader {
        path: PathBuf,
        progress: Progress,
        watcher: WatcherContext,
        events: mpsc::Receiver<AppEvent>,
    }

    fn hero_watcher() -> (WatcherContext, mpsc::Receiver<AppEvent>) {
        let (event_tx, events) = mpsc::channel(8);
        let watcher = WatcherContext {
            sso: None,
            local_character_names: Arc::new(RwLock::new(HashSet::from(["hero".to_string()]))),
            stats: Arc::new(ProxyStatsTracker::default()),
            event_tx,
        };
        (watcher, events)
    }

    fn entered_zones(events: &mut mpsc::Receiver<AppEvent>) -> Vec<String> {
        std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                AppEvent::LocalCharacterUpdate { park, .. } => park,
                _ => None,
            })
            .collect()
    }

    impl Reader {
        fn new(dir: &Path) -> Self {
            let (watcher, events) = hero_watcher();
            Self {
                path: dir.join(HERO),
                progress: Progress::default(),
                watcher,
                events,
            }
        }

        async fn read(&mut self, content: &str) -> Vec<String> {
            std::fs::write(&self.path, content).unwrap();
            let ctx = LineContext {
                watcher: &self.watcher,
                current_zones: &mut HashMap::new(),
                patterns: &LogPatterns::default(),
                faction_batch: &mut None,
            };
            read_new_lines(&self.path, &mut self.progress, ctx).await;
            entered_zones(&mut self.events)
        }
    }

    #[tokio::test]
    async fn reads_on_after_an_unfinished_line_and_in_a_cleared_log() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Reader::new(dir.path());
        let (started, rest) = COMMONS.split_at(40);
        assert_eq!(log.read(&format!("{KAEL}{started}")).await, ["kael"]);
        assert_eq!(
            log.read(&format!("{KAEL}{started}{rest}")).await,
            ["ecommons"]
        );
        assert_eq!(log.read(NEKTULOS).await, ["nektulos"]);
    }

    #[tokio::test]
    async fn a_trimmed_log_repeats_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Reader::new(dir.path());
        let old = format!("{KAEL}{KAEL}{COMMONS}");
        assert_eq!(log.read(&old).await, ["kael", "kael", "ecommons"]);
        assert_eq!(
            log.read(&format!("{COMMONS}{NEKTULOS}")).await,
            ["nektulos"]
        );

        // A tool may also empty the log and write the lines back in pieces.
        for step in ["", KAEL, &old] {
            assert!(log.read(step).await.is_empty(), "{step:?}");
        }
    }

    const SAME_SECOND: &str = "[Sat Nov 21 09:58:12 2026] You have entered Nektulos Forest.\r\n";

    #[tokio::test]
    async fn a_trim_skips_only_matching_occurrences_of_the_last_second() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Reader::new(dir.path());
        let previous = format!("{KAEL}{KAEL}{KAEL}{COMMONS}");
        assert_eq!(
            log.read(&previous).await,
            ["kael", "kael", "kael", "ecommons"]
        );
        assert_eq!(
            log.read(&format!("{previous}{COMMONS}")).await,
            ["ecommons"]
        );
        // Two copies were consumed across ordinary reads. A different
        // message can precede the second copy in a piecemeal rewrite.
        let (first, _) = COMMONS.split_at(30);
        let partial = format!("{COMMONS}{SAME_SECOND}{first}");
        assert_eq!(log.read(&partial).await, ["nektulos"]);
        let complete = format!("{COMMONS}{SAME_SECOND}{COMMONS}{COMMONS}");
        assert_eq!(log.read(&complete).await, ["ecommons"]);
        assert!(log.read(&complete).await.is_empty());
        // A second trim starts a fresh comparison against all three
        // copies and the new message. Only the fourth copy is new.
        assert!(log.read("").await.is_empty());
        let again = format!("{complete}{COMMONS}{NEKTULOS}");
        assert_eq!(log.read(&again).await, ["ecommons", "nektulos"]);
    }

    #[tokio::test]
    async fn a_log_first_seen_later_skips_the_whole_watcher_start_second() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Reader::new(dir.path());
        log.progress = Progress::new_log(log_time(COMMONS).unwrap());
        assert!(log.read(&format!("{KAEL}{COMMONS}")).await.is_empty());
        assert_eq!(
            log.read(&format!("{KAEL}{COMMONS}{SAME_SECOND}{NEKTULOS}"))
                .await,
            ["nektulos"]
        );
    }

    #[tokio::test]
    async fn matching_occurrences_at_startup_are_already_consumed() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Reader::new(dir.path());
        let old = format!("{}{}", KAEL.repeat(6), COMMONS.repeat(20));
        std::fs::write(&log.path, &old).unwrap();
        log.progress = seek_to_tail(&log.path, false).unwrap();
        let trimmed = format!("{}{SAME_SECOND}", COMMONS.repeat(21));
        assert_eq!(log.read(&trimmed).await, ["ecommons", "nektulos"]);
    }

    #[test]
    fn comparison_uses_original_bytes_and_bounds_one_second_of_distinct_lines() {
        let mut progress = Progress::default();
        let first = log_time(COMMONS).unwrap();
        // Both bytes would become the same replacement character in UTF-8.
        let old = b"one\x80";
        let other = b"one\x81";
        assert!(progress.accept(first, old));
        let rest = vec![b'a'; REREAD_WINDOW as usize - old.len()];
        assert!(progress.accept(first, &rest));
        progress.rewind();
        assert!(progress.accept(first, other));
        assert!(!progress.accept(first, old));
        assert!(!progress.accept(first, &rest));
        assert_eq!(progress.bytes, REREAD_WINDOW);
        assert_eq!(progress.lines.len(), 2);
        assert!(progress.accept(log_time(NEKTULOS).unwrap(), other));
        assert_eq!(progress.bytes, other.len() as u64);
        assert_eq!(progress.lines.len(), 1);
    }

    #[tokio::test]
    async fn only_the_end_of_a_long_trimmed_log_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Reader::new(dir.path());
        let hit = "[Sat Nov 21 09:59:40 2026] You slash a giant for 40 points of damage.\r\n";
        let fight = hit.repeat(REREAD_WINDOW as usize / hit.len() + 1);
        std::fs::write(&log.path, fight.repeat(2)).unwrap();
        log.progress = seek_to_tail(&log.path, true).unwrap();
        let trimmed = format!("{NEKTULOS}{fight}{NEKTULOS}");
        assert_eq!(log.read(&trimmed).await, ["nektulos"]);
        assert_eq!(log.progress.offset, Some(trimmed.len() as u64));
    }

    /// A folder with logs and the watcher that reads them.
    struct Watched {
        logs: tempfile::TempDir,
        changed: mpsc::Sender<PathBuf>,
        events: mpsc::Receiver<AppEvent>,
    }

    impl Watched {
        /// Starts with these logs, the latest one last.
        async fn new(logs: &[(&str, &str)]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            for (age, (name, lines)) in (0..).zip(logs) {
                let mut log = std::fs::File::create(dir.path().join(name)).unwrap();
                log.write_all(lines.as_bytes()).unwrap();
                log.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(age))
                    .unwrap();
            }
            let (watcher, events) = hero_watcher();
            let (changed, file_events) = mpsc::channel(1);
            let cancel = CancellationToken::new();
            tokio::spawn(run_watcher_loop(
                dir.path().into(),
                watcher,
                file_events,
                cancel,
            ));
            let watched = Self {
                logs: dir,
                changed,
                events,
            };
            watched.done().await;
            watched
        }

        /// The test clock only goes on when the watcher has nothing left to do.
        async fn done(&self) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }

        /// Adds lines to a log and returns the zones that Hero entered in them.
        async fn add(&mut self, name: &str, lines: &str) -> Vec<String> {
            let path = self.logs.path().join(name);
            let mut log = std::fs::File::options();
            let mut log = log.create(true).append(true).open(&path).unwrap();
            log.write_all(lines.as_bytes()).unwrap();
            drop(log);
            self.changed.send(path).await.unwrap();
            self.done().await;
            entered_zones(&mut self.events)
        }
    }

    /// GINA moves a full log into a folder beside it, and EQ starts a new one.
    /// Until then, the log of another character is the latest.
    #[tokio::test(start_paused = true)]
    async fn a_new_log_after_an_archived_one_is_read_from_its_start() {
        let old = format!("{KAEL}{COMMONS}");
        let mut watched = Watched::new(&[(OTHER, ""), (HERO, &old)]).await;
        let path = watched.logs.path().join(HERO);
        let archive = watched.logs.path().join("Archive");
        std::fs::create_dir(&archive).unwrap();
        std::fs::rename(&path, archive.join(HERO)).unwrap();
        watched.changed.send(path).await.unwrap();
        watched.done().await;
        assert_eq!(watched.add(HERO, NEKTULOS).await, ["nektulos"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_seen_archive_restarts_at_zero_even_if_the_replacement_is_longer() {
        let mut watched = Watched::new(&[(HERO, COMMONS)]).await;
        let path = watched.logs.path().join(HERO);
        std::fs::rename(&path, path.with_extension("old")).unwrap();
        watched.changed.send(path).await.unwrap();
        watched.done().await;
        let fresh = format!("{SAME_SECOND}{NEKTULOS}");
        assert_eq!(watched.add(HERO, &fresh).await, ["nektulos", "nektulos"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_change_of_character_loses_no_line_and_repeats_none() {
        // A short session, so its login is near the end of the log.
        let old = format!("[Sat Nov 21 09:55:00 2026] Welcome to EverQuest!\r\n{KAEL}");
        let mut watched = Watched::new(&[(HERO, &old), (OTHER, KAEL)]).await;
        let news = "[Sat Nov 21 09:59:40 2026] Welcome back!\r\n".repeat(100);
        assert_eq!(
            watched.add(HERO, &format!("{COMMONS}{news}")).await,
            ["ecommons"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_log_that_appears_later_counts_from_its_first_new_line() {
        let mut watched = Watched::new(&[(OTHER, KAEL)]).await;
        let soon = Local::now() + chrono::TimeDelta::minutes(1);
        let first = soon.format("[%a %b %d %H:%M:%S %Y] You have entered Nektulos Forest.\r\n");
        // Someone put an old log there, and EQ goes on with it.
        assert_eq!(
            watched.add(HERO, &format!("{KAEL}{first}")).await,
            ["nektulos"]
        );
    }

    #[test]
    fn starts_at_the_end_of_an_old_log_or_after_a_login_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(HERO);
        let old = "[Sat Nov 21 09:55:01 2026] You have entered Kael Drakkel.\r\n".repeat(100);
        std::fs::write(&path, &old).unwrap();
        let end = seek_to_tail(&path, true).unwrap();
        assert_eq!(end.offset, Some(old.len() as u64));

        let login = format!("{old}[Sat Nov 21 10:00:00 2026] Welcome to EverQuest!");
        std::fs::write(&path, format!("{login}\r\n{}", &old[..590])).unwrap();
        let progress = seek_to_tail(&path, true).unwrap();
        assert_eq!(progress.offset, Some(login.len() as u64));
        assert_eq!(progress.newest, log_time("[Sat Nov 21 10:00:00 2026]"));

        std::fs::write(&path, "").unwrap();
        let empty = Progress {
            offset: Some(0),
            ..Progress::default()
        };
        assert_eq!(seek_to_tail(&path, true).unwrap(), empty);
    }

    fn hit(faction: &str, direction: proxy_core::FactionDirection) -> FactionHit {
        FactionHit {
            faction: faction.into(),
            direction,
        }
    }

    #[test]
    fn faction_hits_batch_per_character_and_log_second() {
        use proxy_core::FactionDirection::*;
        let t0 = Instant::now();
        let mut batch = None;
        let s1 = "Sat Nov 21 09:55:01 2026".to_string();
        let s2 = "Sat Nov 21 09:55:02 2026".to_string();

        assert!(
            push_faction_hit(&mut batch, "Hero", s1.clone(), hit("Coldain", Better), t0).is_none()
        );
        assert!(
            push_faction_hit(&mut batch, "Hero", s1.clone(), hit("Kromrif", Worse), t0).is_none()
        );
        let pending = batch.as_ref().unwrap();
        assert_eq!(pending.hits.len(), 2);
        assert_eq!(pending.flush_at, t0 + FACTION_FLUSH_DELAY);

        let done = push_faction_hit(&mut batch, "Hero", s2.clone(), hit("Coldain", Max), t0)
            .expect("new log second completes the batch");
        assert_eq!(done.eq_log_time, s1);
        assert_eq!(
            done.hits,
            vec![hit("Coldain", Better), hit("Kromrif", Worse)]
        );

        let done = push_faction_hit(&mut batch, "Other", s2.clone(), hit("Coldain", Min), t0)
            .expect("new character completes the batch");
        assert_eq!(done.character, "Hero");
        assert_eq!(batch.as_ref().unwrap().character, "Other");
    }

    #[test]
    fn faction_batch_splits_when_full() {
        use proxy_core::FactionDirection::Better;
        let t0 = Instant::now();
        let mut batch = None;
        let s = "Sat Nov 21 09:55:01 2026";
        for _ in 0..FACTION_BATCH_MAX_HITS {
            assert!(
                push_faction_hit(&mut batch, "Hero", s.into(), hit("Coldain", Better), t0)
                    .is_none()
            );
        }
        let done =
            push_faction_hit(&mut batch, "Hero", s.into(), hit("Coldain", Better), t0).unwrap();
        assert_eq!(done.hits.len(), FACTION_BATCH_MAX_HITS);
        assert_eq!(batch.unwrap().hits.len(), 1);
    }

    #[test]
    fn zone_key_alias() {
        assert_eq!(zone_to_zonekey("Kael Drakkel").as_deref(), Some("kael"));
    }
}
