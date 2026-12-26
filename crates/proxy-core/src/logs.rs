use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::LazyLock;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogEventKind {
    ZoneEnter,
    WhoZone,
    WhoSelf,
    BindConfirm,
    CharinfoBind,
    LevelUp,
    VeliumVapors,
    Fte,
    MobKill,
    YouSlain,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEvent {
    pub kind: LogEventKind,
    pub character: Option<String>,
    pub zone: Option<String>,
    pub detail: Option<String>,
    pub mob: Option<String>,
    pub player: Option<String>,
    pub slayer: Option<String>,
    pub eq_log_time: Option<String>,
    pub level: Option<u32>,
    pub class_name: Option<String>,
}

/// Direction of a faction-standing log line. `Max` / `Min` are the "could not
/// possibly get any better / worse" lines: the hit landed on a capped faction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactionDirection {
    Better,
    Worse,
    Max,
    Min,
}

/// One faction-standing line. The faction name is kept verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactionHit {
    pub faction: String,
    pub direction: FactionDirection,
}

pub struct LogPatterns {
    faction_hit: Regex,
    zone_enter: Regex,
    who_zone: Regex,
    who_self: Regex,
    charinfo_bind: Regex,
    bind_confirm: Regex,
    level_up: Regex,
    velium_vapors: Regex,
    fte: Regex,
    you_slain: Regex,
    mob_slain: Regex,
}

static RAID_TARGETS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    [
        "a broken golem",
        "a dracoliche",
        "an angry goblin",
        "aaryonar",
        "casalen",
        "cazic thule",
        "cekenar",
        "dagarn the destroyer",
        "dain frostreaver iv",
        "derakor the vindicator",
        "dozekar the cursed",
        "dread",
        "druushk",
        "eashen of the sky",
        "essedera",
        "faydedar",
        "fright",
        "gorenaire",
        "gozzrem",
        "grozzmel",
        "guardian kozzalym",
        "hoshkar",
        "ikatiar the venom",
        "innoruuk",
        "jorlleag",
        "kelorek`dar",
        "keldor dek`torek",
        "king tormax",
        "klandicar",
        "krigara",
        "lady mirenilla",
        "lady nevederia",
        "lady vox",
        "lendiniara the keeper",
        "lepethida",
        "lodizal",
        "lord doljonijiarnimorinar",
        "lord feshlak",
        "lord kreizenn",
        "lord koi`doken",
        "lord nagafen",
        "lord vyemm",
        "lord yelinak",
        "master of the guard",
        "master yael",
        "midayor",
        "myga",
        "narandi the wretched",
        "nexona",
        "nillipuss",
        "noble dojorn",
        "phara dar",
        "phinigel autropos",
        "sevalak",
        "severilous",
        "silverwing",
        "sir lucan d`lere",
        "sontalak",
        "stormfeather",
        "talendor",
        "tavekalem",
        "telkorenar",
        "terror",
        "the final arbiter",
        "the progenitor",
        "the statue of rallos zek",
        "trakanon",
        "tunare",
        "vaniki",
        "velketor the sorcerer",
        "venril sathir",
        "verina tomb",
        "vessel drozlin",
        "vilefang",
        "vulak`aerr",
        "wraith of a shissir",
        "wuoshi",
        "xegony",
        "xygoz",
        "yelinak",
        "ymmeln",
        "zlandicar",
        "zlexak",
        "zordak ragefire",
    ]
    .into_iter()
    .collect()
});

pub fn is_raid_target(name: &str) -> bool {
    let lc = name.trim().to_lowercase();
    RAID_TARGETS.contains(lc.as_str())
}

/// Log-file server names (`eqlog_<character>_<server>.txt`) whose events go to
/// an SSO backend with no entry in `SSO_BACKEND_REPORT_SERVERS`: the live P99
/// servers. A test server such as AIH shares character names and raid mobs with
/// them, and its kills, FTEs, locations and heartbeats must not reach a guild.
pub const DEFAULT_SSO_REPORT_SERVERS: &[&str] = &["P1999Green", "project1999", "P1999PVP"];

pub fn character_from_log_path(path: &std::path::Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".txt")?;
    let parts: Vec<&str> = stem.split('_').collect();
    if parts.len() >= 3 && parts[0] == "eqlog" {
        Some(parts[1].to_string())
    } else {
        None
    }
}

/// Server name from an `eqlog_<character>_<server>.txt` path.
pub fn server_from_log_path(path: &std::path::Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".txt")?;
    let mut parts = stem.splitn(3, '_');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("eqlog"), Some(_), Some(server)) if !server.is_empty() => Some(server.to_string()),
        _ => None,
    }
}

/// Whether events read from this log may be reported to an SSO backend that
/// accepts `report_servers` (matched case-insensitively).
pub fn log_reports_to_sso<S: AsRef<str>>(path: &std::path::Path, report_servers: &[S]) -> bool {
    server_from_log_path(path).is_some_and(|server| {
        report_servers
            .iter()
            .any(|allowed| allowed.as_ref().eq_ignore_ascii_case(&server))
    })
}

impl Default for LogPatterns {
    fn default() -> Self {
        let ts = r"\[(?P<time>\w{3} \w{3} \d{2} \d\d:\d\d:\d\d \d{4})\] +";
        Self {
            faction_hit: Regex::new(&format!(
                r"^{ts}Your faction standing with (?P<faction>.+?) (?:got (?P<dir>better|worse)|could not possibly get any (?P<cap>better|worse))\.$"
            ))
            .unwrap(),
            zone_enter: Regex::new(&format!(r"^{ts}You have entered (?P<zone>.*?)\.$")).unwrap(),
            who_zone: Regex::new(&format!(
                r"^{ts}There (?:are|is) (?P<num>\d+) players? in (?P<zone>.+?)\.$"
            ))
            .unwrap(),
            who_self: Regex::new(&format!(
                r"^{ts}\[(?P<level>\d+) (?P<klass>[\w ]+?)\] (?P<name>\w+) "
            ))
            .unwrap(),
            charinfo_bind: Regex::new(&format!(r"^{ts}You are currently bound in: (?P<zone>.*)"))
                .unwrap(),
            bind_confirm: Regex::new(&format!(r"^{ts}You feel yourself bind to the area\."))
                .unwrap(),
            level_up: Regex::new(&format!(
                r"^{ts}You have gained a level! Welcome to level (?P<level>\d+)!$"
            ))
            .unwrap(),
            velium_vapors: Regex::new(&format!(
                r"^{ts}Your Vial of Velium Vapors begins to glow\."
            ))
            .unwrap(),
            fte: Regex::new(&format!(r"^{ts}(?P<mob>.+?) engages (?P<player>\w+)!")).unwrap(),
            you_slain: Regex::new(&format!(r"^{ts}You have slain (?P<mob>.+?)!")).unwrap(),
            mob_slain: Regex::new(&format!(
                r"^{ts}(?P<mob>.+?) has been slain by (?P<slayer>.+?)!"
            ))
            .unwrap(),
        }
    }
}

impl LogPatterns {
    /// Parse a faction-standing line into its EQ log time and hit.
    pub fn faction_hit(&self, line: &str) -> Option<(String, FactionHit)> {
        let caps = self.faction_hit.captures(line)?;
        let direction = match (
            caps.name("dir").map(|m| m.as_str()),
            caps.name("cap").map(|m| m.as_str()),
        ) {
            (Some("better"), _) => FactionDirection::Better,
            (Some("worse"), _) => FactionDirection::Worse,
            (_, Some("better")) => FactionDirection::Max,
            (_, Some("worse")) => FactionDirection::Min,
            _ => return None,
        };
        Some((
            caps["time"].to_string(),
            FactionHit {
                faction: caps["faction"].to_string(),
                direction,
            },
        ))
    }

    pub fn classify(&self, line: &str) -> LogEvent {
        let entered = self.zone_enter.captures(line);
        // "an Arena (PvP) area" and the like are places within the zone.
        if let Some(caps) = entered.filter(|caps| !caps["zone"].starts_with("an ")) {
            return LogEvent {
                kind: LogEventKind::ZoneEnter,
                character: None,
                zone: Some(caps["zone"].to_string()),
                detail: None,
                mob: None,
                player: None,
                slayer: None,
                eq_log_time: Some(caps["time"].to_string()),
                level: None,
                class_name: None,
            };
        }
        if let Some(caps) = self.who_zone.captures(line) {
            return LogEvent {
                kind: LogEventKind::WhoZone,
                character: None,
                zone: Some(caps["zone"].to_string()),
                detail: None,
                mob: None,
                player: None,
                slayer: None,
                eq_log_time: Some(caps["time"].to_string()),
                level: None,
                class_name: None,
            };
        }
        if let Some(caps) = self.who_self.captures(line) {
            return LogEvent {
                kind: LogEventKind::WhoSelf,
                character: Some(caps["name"].to_string()),
                zone: None,
                detail: None,
                mob: None,
                player: None,
                slayer: None,
                eq_log_time: Some(caps["time"].to_string()),
                level: caps["level"].parse().ok(),
                class_name: Some(caps["klass"].to_string()),
            };
        }
        if let Some(caps) = self.charinfo_bind.captures(line) {
            return LogEvent {
                kind: LogEventKind::CharinfoBind,
                character: None,
                zone: Some(caps["zone"].to_string()),
                detail: None,
                mob: None,
                player: None,
                slayer: None,
                eq_log_time: Some(caps["time"].to_string()),
                level: None,
                class_name: None,
            };
        }
        if let Some(caps) = self.bind_confirm.captures(line) {
            return LogEvent {
                kind: LogEventKind::BindConfirm,
                character: None,
                zone: None,
                detail: None,
                mob: None,
                player: None,
                slayer: None,
                eq_log_time: Some(caps["time"].to_string()),
                level: None,
                class_name: None,
            };
        }
        if let Some(caps) = self.level_up.captures(line) {
            return LogEvent {
                kind: LogEventKind::LevelUp,
                character: None,
                zone: None,
                detail: Some(caps["level"].to_string()),
                mob: None,
                player: None,
                slayer: None,
                eq_log_time: Some(caps["time"].to_string()),
                level: caps["level"].parse().ok(),
                class_name: None,
            };
        }
        if let Some(caps) = self.velium_vapors.captures(line) {
            return LogEvent {
                kind: LogEventKind::VeliumVapors,
                character: None,
                zone: None,
                detail: None,
                mob: None,
                player: None,
                slayer: None,
                eq_log_time: Some(caps["time"].to_string()),
                level: None,
                class_name: None,
            };
        }
        if let Some(caps) = self.fte.captures(line) {
            return LogEvent {
                kind: LogEventKind::Fte,
                character: None,
                zone: None,
                detail: None,
                mob: Some(caps["mob"].to_string()),
                player: Some(caps["player"].to_string()),
                slayer: None,
                eq_log_time: Some(caps["time"].to_string()),
                level: None,
                class_name: None,
            };
        }
        if let Some(caps) = self.you_slain.captures(line) {
            return LogEvent {
                kind: LogEventKind::YouSlain,
                character: None,
                zone: None,
                detail: None,
                mob: Some(caps["mob"].to_string()),
                player: None,
                slayer: None,
                eq_log_time: Some(caps["time"].to_string()),
                level: None,
                class_name: None,
            };
        }
        if let Some(caps) = self.mob_slain.captures(line) {
            return LogEvent {
                kind: LogEventKind::MobKill,
                character: None,
                zone: None,
                detail: None,
                mob: Some(caps["mob"].to_string()),
                player: None,
                slayer: Some(caps["slayer"].to_string()),
                eq_log_time: Some(caps["time"].to_string()),
                level: None,
                class_name: None,
            };
        }
        LogEvent {
            kind: LogEventKind::Unknown,
            character: None,
            zone: None,
            detail: None,
            mob: None,
            player: None,
            slayer: None,
            eq_log_time: None,
            level: None,
            class_name: None,
        }
    }

    /// How many bytes at the end of a log [`Self::tail_offset`] looks at.
    pub const TAIL_WINDOW: usize = 1000;

    pub fn tail_offset(content: &[u8]) -> usize {
        const MARKER: &[u8] = b"Welcome to EverQuest!";
        let start = content.len().saturating_sub(Self::TAIL_WINDOW);
        let slice = &content[start..];
        if let Some(pos) = slice.windows(MARKER.len()).rposition(|w| w == MARKER) {
            start + pos + MARKER.len()
        } else {
            content.len()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TS: &str = "[Wed Jul 30 12:00:00 2026] ";

    #[test]
    fn server_from_log_path_reads_the_last_part() {
        use std::path::Path;
        assert_eq!(
            server_from_log_path(Path::new("Logs/eqlog_Hero_P1999Green.txt")).as_deref(),
            Some("P1999Green")
        );
        assert_eq!(server_from_log_path(Path::new("eqlog_Hero.txt")), None);
        assert_eq!(server_from_log_path(Path::new("eqlog_Hero_.txt")), None);
        assert_eq!(server_from_log_path(Path::new("dbg.txt")), None);
    }

    #[test]
    fn default_report_servers_are_the_live_p99_servers() {
        use std::path::Path;
        for live in [
            "eqlog_Hero_P1999Green.txt",
            "eqlog_Hero_project1999.txt",
            "eqlog_Hero_P1999PVP.txt",
            "eqlog_Hero_p1999green.txt",
        ] {
            assert!(
                log_reports_to_sso(Path::new(live), DEFAULT_SSO_REPORT_SERVERS),
                "{live}"
            );
        }
        for other in [
            "eqlog_Hero_aih.txt",
            "eqlog_Hero_test.txt",
            "eqlog_Hero.txt",
        ] {
            assert!(
                !log_reports_to_sso(Path::new(other), DEFAULT_SSO_REPORT_SERVERS),
                "{other}"
            );
        }
    }

    #[test]
    fn a_guild_list_replaces_the_default() {
        use std::path::Path;
        let green_only = ["P1999Green".to_string()];
        assert!(log_reports_to_sso(
            Path::new("eqlog_Hero_P1999Green.txt"),
            &green_only
        ));
        assert!(!log_reports_to_sso(
            Path::new("eqlog_Hero_project1999.txt"),
            &green_only
        ));
        assert!(!log_reports_to_sso(
            Path::new("eqlog_Hero_P1999Green.txt"),
            &[] as &[String]
        ));
    }

    #[test]
    fn an_area_within_a_zone_is_not_a_new_zone() {
        let patterns = LogPatterns::default();
        let enter = |place| patterns.classify(&format!("{TS}You have entered {place}."));
        let zone = enter("The Arena");
        assert_eq!(zone.kind, LogEventKind::ZoneEnter);
        assert_eq!(zone.zone.as_deref(), Some("The Arena"));
        for area in [
            "an Arena (PvP) area",
            "an area where levitation effects do not function",
        ] {
            assert_eq!(enter(area).kind, LogEventKind::Unknown, "{area}");
        }
    }

    #[test]
    fn classify_bind_confirm() {
        let patterns = LogPatterns::default();
        let event = patterns.classify(&format!("{TS}You feel yourself bind to the area."));
        assert_eq!(event.kind, LogEventKind::BindConfirm);
    }

    #[test]
    fn classify_charinfo_bind() {
        let patterns = LogPatterns::default();
        let event = patterns.classify(&format!("{TS}You are currently bound in: Kael Drakkel"));
        assert_eq!(event.kind, LogEventKind::CharinfoBind);
        assert_eq!(event.zone.as_deref(), Some("Kael Drakkel"));
    }

    #[test]
    fn classify_who_self() {
        let patterns = LogPatterns::default();
        let event = patterns.classify(&format!(
            "{TS}[60 Cleric] Healername tells the guild, hello"
        ));
        assert_eq!(event.kind, LogEventKind::WhoSelf);
        assert_eq!(event.character.as_deref(), Some("Healername"));
        assert_eq!(event.level, Some(60));
        assert_eq!(event.class_name.as_deref(), Some("Cleric"));
    }

    #[test]
    fn classify_velium_vapors() {
        let patterns = LogPatterns::default();
        let event = patterns.classify(&format!("{TS}Your Vial of Velium Vapors begins to glow."));
        assert_eq!(event.kind, LogEventKind::VeliumVapors);
    }

    #[test]
    fn faction_hit_lines() {
        let patterns = LogPatterns::default();
        for (text, faction, direction) in [
            (
                "Your faction standing with Coldain got better.",
                "Coldain",
                FactionDirection::Better,
            ),
            (
                "Your faction standing with Kromrif got worse.",
                "Kromrif",
                FactionDirection::Worse,
            ),
            (
                "Your faction standing with Claws of Veeshan could not possibly get any better.",
                "Claws of Veeshan",
                FactionDirection::Max,
            ),
            (
                "Your faction standing with Dain Frostreaver IV could not possibly get any worse.",
                "Dain Frostreaver IV",
                FactionDirection::Min,
            ),
        ] {
            let (time, hit) = patterns
                .faction_hit(&format!("{TS}{text}"))
                .unwrap_or_else(|| panic!("no match: {text}"));
            assert_eq!(time, "Wed Jul 30 12:00:00 2026");
            assert_eq!(hit.faction, faction);
            assert_eq!(hit.direction, direction);
        }
    }

    #[test]
    fn faction_hit_rejects_lookalikes() {
        let patterns = LogPatterns::default();
        for text in [
            "Your faction standing with Coldain got better",
            "Your faction standing with Coldain got much better.",
            "Hero tells the guild, 'Your faction standing with Coldain got better.'",
            "a Coldain guard regards you as an ally -- looks like quite a gamble.",
        ] {
            assert!(
                patterns.faction_hit(&format!("{TS}{text}")).is_none(),
                "unexpected match: {text}"
            );
        }
        assert!(patterns
            .faction_hit("Your faction standing with Coldain got better.")
            .is_none());
    }

    #[test]
    fn faction_direction_wire_names() {
        assert_eq!(
            serde_json::to_value(FactionDirection::Max).unwrap(),
            serde_json::json!("max")
        );
    }

    #[test]
    fn raid_targets_include_union_entries() {
        for name in [
            "wraith of a shissir",
            "xygoz",
            "ymmeln",
            "zlexak",
            "zordak ragefire",
            "xegony",
            "yelinak",
        ] {
            assert!(is_raid_target(name), "missing raid target: {name}");
        }
    }
}
