//! Punishment policy: turn accumulated violation level into a silent kick.
//!
//! The operator asked for silent detection: no chat warning, no angle set-back,
//! no hint about which check fired. A player who reaches `kick_vl` is removed
//! and recorded; permanent bans stay manual (console `l4ac_banid`, or the HTTP
//! API later) unless `ban_on_kick` is enabled.
//!
//! The kick reason is the check whose flag *crossed the threshold* -- the last
//! rule to push the counter over `kick_vl`, not the all-time biggest one. That
//! is both simpler and closer to what an operator wants to read in the log.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::cmd::CmdQueue;
use crate::detector::{Alert, SessionId};
use crate::state::PlayerMeta;

pub const DEFAULT_KICK_VL: u32 = 60;

#[derive(Clone)]
pub struct Config {
    pub kick_vl: u32,
    pub notice: String,
    /// Append the check name that crossed the threshold to the kick message.
    pub notice_reason: bool,
    pub ban_on_kick: bool,
    /// WebUI debug mode: stream per-decision traces into the live event feed and
    /// write them next to a `--analyze` capture. Diagnostics only; the rules
    /// still score exactly the same.
    pub debug: bool,
    /// Rule name -> violation level; empty means "use the built-in table".
    pub weights: HashMap<String, u32>,
    pub bans_file: PathBuf,
    pub suspects_file: PathBuf,
    /// Human-readable text per check, overridable from the config file.
    pub reasons: HashMap<String, String>,
}

impl Default for Config {
    fn default() -> Config {
        let mut reasons = HashMap::new();
        for (k, v) in [
            (
                "AIM_STATISTICS",
                "aim statistics outlier (IQR/entropy/kurtosis)",
            ),
            ("AIM_ML_UNUSUAL", "rotation model: unusual rotation pattern"),
            ("AIM_ML_STRANGE", "rotation model: strange rotation pattern"),
            (
                "AIM_ML_SUSPECTED",
                "rotation model: suspicious rotation pattern",
            ),
            ("AIM_COMPLEX", "aim component heuristic (sync)"),
            ("AIM_ANALYSIS", "aim analysis outlier/rank"),
            ("AIM_CONSTANT", "constant aim rotation"),
            ("AIM_INVALID", "invalid aim values (pitch/distinct)"),
            ("AIM_SMOOTH", "smoothed aim rotation"),
            ("AIM_FACTOR", "aim factor analysis"),
            ("AIM_BASIC", "basic aim heuristic"),
            (
                "AIMBOT",
                "aimbot: a server-confirmed hit on a lined-up, mouse-free view",
            ),
            ("ROTATION", "suspicious view angle change"),
            ("CMD_SEQ", "usercmd sequence regression"),
            (
                "MOVEMENT",
                "sustained movement faster than the game can produce",
            ),
            ("CMD_RATE", "usercmd rate above tick rate"),
            ("CMD_BURST", "oversized usercmd packets"),
            ("CMD_FLOOD", "client command flood"),
            ("CONN_FLOOD", "connection flood from one address"),
            ("DUCK_DELAY", "duck delay bypass bit"),
            ("FIRE_RATE", "fire rate above weapon limit"),
            ("TELEPORT", "position jump between samples"),
        ] {
            reasons.insert(k.to_string(), v.to_string());
        }
        Config {
            kick_vl: DEFAULT_KICK_VL,
            notice: "L4AC".to_string(),
            notice_reason: false,
            ban_on_kick: false,
            debug: false,
            weights: HashMap::new(),
            bans_file: PathBuf::from("bans.txt"),
            suspects_file: PathBuf::from("suspects.jsonl"),
            reasons,
        }
    }
}

impl Config {
    /// Writes the whole table back to disk so a WebUI edit survives a restart.
    /// The format is the one `load()` parses, so an operator can still hand-edit
    /// the file between runs.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut out = String::new();
        out.push_str("# L4AC detector config -- written by the WebUI, hand edits are fine.\n");
        out.push_str("# Rule weights are violation levels; a check fires at `kick_vl`.\n\n");
        out.push_str("[punish]\n");
        out.push_str(&format!("kick_vl = {}\n", self.kick_vl));
        out.push_str(&format!("notice = \"{}\"\n", self.notice));
        out.push_str(&format!("notice_reason = {}\n", self.notice_reason));
        out.push_str(&format!("ban_on_kick = {}\n\n", self.ban_on_kick));
        out.push_str("# WebUI debug mode: per-decision traces in the event feed.\n");
        out.push_str(&format!("debug = {}\n\n", self.debug));
        out.push_str("[weights]\n");
        let mut rules: Vec<&String> = self.weights.keys().collect();
        rules.sort();
        for k in rules {
            out.push_str(&format!("{} = {}\n", k, self.weights[k]));
        }
        out.push_str("\n[paths]\n");
        out.push_str(&format!("bans_file = \"{}\"\n", self.bans_file.display()));
        out.push_str(&format!(
            "suspects_file = \"{}\"\n",
            self.suspects_file.display()
        ));
        out.push_str("\n[reasons]\n");
        let mut reasons: Vec<&String> = self.reasons.keys().collect();
        reasons.sort();
        for k in reasons {
            out.push_str(&format!("{} = \"{}\"\n", k, self.reasons[k]));
        }

        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, out)?;
        fs::rename(&tmp, path)
    }

    pub fn reason(&self, rule: &str) -> String {
        self.reasons
            .get(rule)
            .cloned()
            .unwrap_or_else(|| rule.to_ascii_lowercase())
    }

    /// Rejects values that would make the detector unusable, before they can be
    /// written to disk or made live. The WebUI calls this through
    /// `Policy::apply_config`, so a bad form never half-applies.
    pub fn validate(&self) -> Result<(), String> {
        if self.kick_vl == 0 {
            return Err("kick_vl must be at least 1 (0 would kick every player)".to_string());
        }
        if self.kick_vl > 10_000 {
            return Err(format!(
                "kick_vl {} is out of range (max 10000)",
                self.kick_vl
            ));
        }
        if self.notice.is_empty() {
            return Err("notice must not be empty".to_string());
        }
        if self.notice.chars().count() > 120 {
            return Err("notice must be at most 120 characters".to_string());
        }
        if self.notice.chars().any(|c| c.is_control()) {
            return Err("notice must not contain control characters".to_string());
        }
        for (rule, vl) in &self.weights {
            if *vl > 10_000 {
                return Err(format!("weight {rule} = {vl} is out of range (max 10000)"));
            }
        }
        Ok(())
    }

    /// Minimal `key = value` reader: `[section]` headers, `#` comments, string or
    /// bare scalars. No dependency on a TOML crate -- this stays std-only.
    pub fn load(path: &Path) -> Config {
        let mut cfg = Config::default();
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(_) => return cfg,
        };

        let mut section = String::new();
        for raw in text.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].trim().to_ascii_lowercase();
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim().trim_matches('"').to_string();

            match (section.as_str(), key.as_str()) {
                ("punish", "kick_vl") => {
                    if let Ok(v) = value.parse() {
                        cfg.kick_vl = v;
                    }
                }
                ("punish", "notice") => cfg.notice = value,
                ("punish", "notice_reason") => {
                    cfg.notice_reason = value == "true" || value == "1" || value == "yes"
                }
                ("punish", "ban_on_kick") => cfg.ban_on_kick = value == "true" || value == "1",
                ("punish", "debug") => cfg.debug = value == "true" || value == "1",
                ("weights", k) => {
                    if let Ok(v) = value.parse::<u32>() {
                        cfg.weights.insert(k.to_ascii_uppercase(), v);
                    }
                }
                ("paths", "bans_file") => cfg.bans_file = PathBuf::from(value),
                ("paths", "suspects_file") => cfg.suspects_file = PathBuf::from(value),
                ("reasons", k) => {
                    cfg.reasons.insert(k.to_ascii_uppercase(), value);
                }
                _ => {}
            }
        }
        cfg
    }
}

/// What the UI needs to show one punishment.
#[derive(Clone)]
pub struct KickOut {
    pub slot: u32,
    pub name: String,
    pub steamid: u64,
    pub vl: u32,
    pub check: String,
    pub reason: String,
    /// rule -> stacked VL at kick time, so the UI can show every detection that
    /// contributed, not just the last one that crossed the threshold.
    pub breakdown: BTreeMap<String, u32>,
}

pub struct Policy {
    pub cfg: Config,
    queue: Option<CmdQueue>,
    /// slot -> (session, violation level at kick time). The session is what
    /// prevents a double kick: the next player on the same seat is a different
    /// session and must be policed from zero, not inherit the block.
    kicked: HashMap<u32, (SessionId, u32)>,
    /// steamid -> reason, the in-memory copy of bans.txt
    bans: BTreeMap<u64, String>,
}

impl Policy {
    pub fn new(cfg: Config, queue: Option<CmdQueue>) -> Policy {
        let mut bans = BTreeMap::new();
        if let Ok(text) = fs::read_to_string(&cfg.bans_file) {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let (sid, reason) = line.split_once('|').unwrap_or((line, ""));
                if let Some(v) = parse_steam_id(sid) {
                    bans.insert(v, reason.to_string());
                }
            }
        }

        let p = Policy {
            cfg,
            queue,
            kicked: HashMap::new(),
            bans,
        };

        if let Some(q) = &p.queue {
            q.push(&format!("notice {}", p.cfg.notice));
            q.push("reload");
        }
        crate::serve::log_line(&format!(
            "policy: kick at {} VL, notice {:?}, ban_on_kick={}, blacklist={} entries",
            p.cfg.kick_vl,
            p.cfg.notice,
            p.cfg.ban_on_kick,
            p.bans.len()
        ));
        p
    }

    pub fn banned(&self, steamid: u64) -> Option<&str> {
        self.bans.get(&steamid).map(|s| s.as_str())
    }

    /// The current blacklist, for `GET /api/bans`.
    pub fn bans_iter(&self) -> impl Iterator<Item = (&u64, &String)> {
        self.bans.iter()
    }

    /// Adds a SteamID to the blacklist, rewrites bans.txt and tells the
    /// extension to reload it. Returns true when the list changed.
    pub fn ban(&mut self, steamid: u64, reason: &str) -> bool {
        if steamid == 0 {
            return false;
        }
        self.bans.insert(steamid, reason.to_string());
        if write_bans(&self.cfg.bans_file, &self.bans).is_err() {
            crate::serve::log_err(&format!(
                "policy: could not write {}",
                self.cfg.bans_file.display()
            ));
        }
        if let Some(q) = &self.queue {
            q.push(&format!("ban {} {}", steamid, reason));
        }
        crate::serve::log_line(&format!("policy: banned {} ({})", steamid, reason));
        true
    }

    /// Removes a SteamID from the blacklist and tells the extension to reload.
    pub fn unban(&mut self, steamid: u64) -> bool {
        if self.bans.remove(&steamid).is_none() {
            return false;
        }
        if write_bans(&self.cfg.bans_file, &self.bans).is_err() {
            crate::serve::log_err(&format!(
                "policy: could not write {}",
                self.cfg.bans_file.display()
            ));
        }
        if let Some(q) = &self.queue {
            q.push(&format!("unban {}", steamid));
        }
        crate::serve::log_line(&format!("policy: unbanned {}", steamid));
        true
    }

    /// Called for every flag the detector produces. Returns one record per kick,
    /// which the caller mirrors into the UI state.
    pub fn on_alerts(
        &mut self,
        alerts: &[Alert],
        players: &BTreeMap<u32, PlayerMeta>,
    ) -> Vec<KickOut> {
        self.on_alerts_with(alerts, players, self.cfg.kick_vl)
    }

    /// Same as [`Policy::on_alerts`], but with the threshold the caller measured
    /// when it started evaluating the event. The reader snapshots the effective
    /// config once per event, so a config edit arriving mid-event cannot make the
    /// score and the threshold disagree about the same flag.
    pub fn on_alerts_with(
        &mut self,
        alerts: &[Alert],
        players: &BTreeMap<u32, PlayerMeta>,
        kick_vl: u32,
    ) -> Vec<KickOut> {
        let mut out = Vec::new();
        for alert in alerts {
            // A disconnect is not a violation: the player is already leaving, so
            // a kick would only bounce off the closed slot (`kick: no userid`).
            // It used to fire a second kick record for a player the engine had
            // just kicked, because the session-end bookkeeping cleared the
            // `kicked` marker before this alert was judged.
            if alert.rule == "DISCONNECT" {
                continue;
            }
            if alert.score < kick_vl {
                continue;
            }
            if self
                .kicked
                .get(&alert.slot)
                .is_some_and(|(session, _)| *session == alert.session)
            {
                continue;
            }

            let sid = players.get(&alert.slot).map(|p| p.steamid).unwrap_or(0);
            let name = players
                .get(&alert.slot)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| format!("#{}", alert.slot));

            // the check whose flag crossed the threshold, per operator request
            let reason = self.cfg.reason(alert.rule);

            self.kicked.insert(alert.slot, (alert.session, alert.score));
            if let Some(q) = &self.queue {
                q.push(&self.kick_command(alert.slot, alert.rule, &reason));
                if self.cfg.ban_on_kick && sid != 0 {
                    q.push(&format!("ban {} {}", sid, reason));
                }
            }

            let line = format!(
                "KICK slot={} name={:?} steamid={} vl={} check={} reason={:?}",
                alert.slot, name, sid, alert.score, alert.rule, reason
            );
            crate::serve::log_line(&format!("[PUNISH] {}", line));
            out.push(KickOut {
                slot: alert.slot,
                name: name.clone(),
                steamid: sid,
                vl: alert.score,
                check: alert.rule.to_string(),
                reason: reason.clone(),
                breakdown: alert.breakdown.clone(),
            });

            if sid != 0 {
                append_suspect(
                    &self.cfg.suspects_file,
                    sid,
                    &name,
                    alert.slot,
                    alert.score,
                    alert.rule,
                    &reason,
                    &alert.detail,
                );
            }
        }
        out
    }

    /// Pushes a new client-visible kick notice to the extension and remembers it.
    pub fn set_notice(&mut self, notice: String) {
        if notice.is_empty() {
            return;
        }
        self.cfg.notice = notice.clone();
        if let Some(q) = &self.queue {
            q.push(&format!("notice {}", notice));
        }
        crate::serve::log_line(&format!("[CONFIG] notice -> {:?}", notice));
    }

    /// The ring command that kicks `slot`. With `notice_reason` the client sees
    /// which check fired (the operator opted in); otherwise only the notice text
    /// is shown and the reason stays in the logs / suspects list.
    pub fn kick_command(&self, slot: u32, rule: &str, reason: &str) -> String {
        if self.cfg.notice_reason {
            format!("kickmsg {} {} ({})", slot, self.cfg.notice, rule)
        } else {
            format!("kick {} {}", slot, reason)
        }
    }

    /// Forgets the kick state of a slot when the player disconnects, so the next
    /// occupant of that slot is judged on their own record.
    pub fn forget(&mut self, slot: u32) {
        self.kicked.remove(&slot);
    }

    /// Applies a fully validated config: validate, write, and only then make it
    /// the live one.
    ///
    /// The order matters. The WebUI used to mutate `policy.cfg` field by field
    /// and save afterwards, so a failed write (read-only volume, permission)
    /// left the process running the new values while the file on disk kept the
    /// old ones -- a restart silently reverted an edit the operator believed was
    /// live, or worse, the running server policed with a threshold that no file
    /// records. Now nothing changes unless the file does.
    pub fn apply_config(&mut self, candidate: Config, path: &Path) -> Result<(), String> {
        candidate.validate()?;
        candidate
            .save(path)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        let notice_changed = candidate.notice != self.cfg.notice;
        self.cfg = candidate;
        if notice_changed {
            let notice = self.cfg.notice.clone();
            self.set_notice(notice);
        }
        crate::serve::log_line(&format!("[CONFIG] applied {}", path.display()));
        Ok(())
    }
}

fn write_bans(path: &Path, bans: &BTreeMap<u64, String>) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("txt.tmp");
    let mut file = fs::File::create(&tmp)?;
    writeln!(
        file,
        "# L4AC server blacklist -- one SteamID per line: id|reason"
    )?;
    writeln!(
        file,
        "# written by l4ac; the extension reloads it on change"
    )?;
    for (sid, reason) in bans {
        writeln!(file, "{}|{}", steamid_to_steam2(*sid), reason)?;
    }
    file.sync_all()?;
    fs::rename(&tmp, path)
}

fn append_suspect(
    path: &Path,
    steamid: u64,
    name: &str,
    slot: u32,
    vl: u32,
    check: &str,
    reason: &str,
    detail: &str,
) {
    let ms = unsafe { GetTickCount64() };
    let line = format!(
        "{{\"ts\":{},\"steamid\":{},\"name\":\"{}\",\"slot\":{},\"vl\":{},\"check\":\"{}\",\"reason\":\"{}\",\"detail\":\"{}\"}}",
        ms,
        steamid,
        json_escape(name),
        slot,
        vl,
        json_escape(check),
        json_escape(reason),
        json_escape(detail)
    );
    let res = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| writeln!(f, "{}", line));
    if let Err(e) = res {
        crate::serve::log_err(&format!(
            "policy: could not append {}: {}",
            path.display(),
            e
        ));
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn steamid_to_steam2(sid: u64) -> String {
    if sid < 76561197960265728 {
        return sid.to_string();
    }
    let y = sid & 1;
    let z = (sid - 76561197960265728) >> 1;
    format!("STEAM_1:{}:{}", y, z)
}

pub fn parse_steam_id(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Some(rest) = s
        .strip_prefix("STEAM_")
        .or_else(|| s.strip_prefix("steam_"))
    {
        let mut parts = rest.split(':');
        let _universe = parts.next()?;
        let y: u64 = parts.next()?.trim().parse().ok()?;
        let z: u64 = parts.next()?.trim().parse().ok()?;
        return Some(76561197960265728 + (z << 1) + y);
    }
    s.parse::<u64>().ok().filter(|v| *v >= 76561197960265728)
}

#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount64() -> u64;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam2_roundtrip() {
        for sid in [76561199076664128u64, 76561197960265729, 76561198000000002] {
            let s2 = steamid_to_steam2(sid);
            assert!(s2.starts_with("STEAM_1:"), "{s2}");
            assert_eq!(parse_steam_id(&s2), Some(sid));
        }
        assert_eq!(parse_steam_id("76561199076664128"), Some(76561199076664128));
        assert_eq!(parse_steam_id("nonsense"), None);
    }

    #[test]
    fn config_parses_sections() {
        let dir = std::env::temp_dir().join("mac_policy_test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("configs.toml");
        std::fs::write(
            &path,
            "# comment\n[punish]\nkick_vl = 42\nnotice = \"Pwned\"\nban_on_kick = true\n\n[reasons]\nROTATION = \"snap\"\n",
        )
        .unwrap();

        let cfg = Config::load(&path);
        assert_eq!(cfg.kick_vl, 42);
        assert_eq!(cfg.notice, "Pwned");
        assert!(cfg.ban_on_kick);
        assert_eq!(cfg.reason("ROTATION"), "snap");
        assert_eq!(cfg.reason("TELEPORT"), "position jump between samples");
    }

    #[test]
    fn config_parses_weights_and_notice_reason() {
        let dir = std::env::temp_dir().join("mac_cfg_weights_test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("configs.toml");
        std::fs::write(
            &path,
            "[punish]\nnotice_reason = true\n\n[weights]\nROTATION = 5\naim_basic = 90\n",
        )
        .unwrap();

        let cfg = Config::load(&path);
        assert!(cfg.notice_reason);
        assert_eq!(cfg.weights.get("ROTATION"), Some(&5));
        // keys are normalised so the file can be written in lower case
        assert_eq!(cfg.weights.get("AIM_BASIC"), Some(&90));
    }

    #[test]
    fn config_save_roundtrip() {
        let dir = std::env::temp_dir().join("mac_cfg_save_test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("configs.toml");

        let mut cfg = Config::default();
        cfg.kick_vl = 75;
        cfg.notice = "AC".to_string();
        cfg.notice_reason = true;
        cfg.ban_on_kick = true;
        cfg.debug = true;
        cfg.weights.insert("ROTATION".to_string(), 44);
        cfg.save(&path).unwrap();

        let back = Config::load(&path);
        assert_eq!(back.kick_vl, 75);
        assert_eq!(back.notice, "AC");
        assert!(back.notice_reason);
        assert!(back.ban_on_kick);
        assert!(back.debug, "the WebUI debug switch survives a save/load");
        assert_eq!(back.weights.get("ROTATION"), Some(&44));
        // untouched entries keep their default text
        assert_eq!(back.reason("ROTATION"), cfg.reason("ROTATION"));
    }

    #[test]
    fn kick_command_uses_notice_reason_switch() {
        let mut cfg = Config::default();
        cfg.notice = "L4AC".to_string();
        cfg.bans_file = std::env::temp_dir().join("mac_cfg_kickcmd_bans.txt");

        let policy = Policy::new(cfg.clone(), None);
        assert_eq!(
            policy.kick_command(3, "ROTATION", "suspicious view angle change"),
            "kick 3 suspicious view angle change"
        );

        cfg.notice_reason = true;
        let policy = Policy::new(cfg, None);
        assert_eq!(
            policy.kick_command(3, "ROTATION", "suspicious view angle change"),
            "kickmsg 3 L4AC (ROTATION)"
        );
    }

    #[test]
    fn policy_kicks_at_threshold_once() {
        let mut cfg = Config::default();
        cfg.kick_vl = 60;
        cfg.bans_file = std::env::temp_dir().join("mac_policy_test_bans.txt");
        cfg.suspects_file = std::env::temp_dir().join("mac_policy_test_suspects.jsonl");

        let mut players = BTreeMap::new();
        players.insert(
            1,
            PlayerMeta {
                name: "cheater".to_string(),
                steamid: 76561199076664128,
                bot: false,
            },
        );

        let mut policy = Policy::new(cfg, None);
        let below = vec![Alert {
            rule: "ROTATION",
            slot: 1,
            session: SessionId(1),
            tick: 10,
            score: 30,
            detail: "dyaw=90".to_string(),
            breakdown: BTreeMap::new(),
        }];
        assert!(policy.on_alerts(&below, &players).is_empty());

        let crossed = vec![Alert {
            rule: "ROTATION",
            slot: 1,
            session: SessionId(1),
            tick: 60,
            score: 60,
            detail: "error=1.2".to_string(),
            breakdown: BTreeMap::new(),
        }];
        let out = policy.on_alerts(&crossed, &players);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].check, "ROTATION");
        assert_eq!(out[0].vl, 60);
        assert_eq!(out[0].slot, 1);

        // a second flag from the same slot must not kick twice
        let again = vec![Alert {
            rule: "TELEPORT",
            slot: 1,
            session: SessionId(1),
            tick: 80,
            score: 80,
            detail: "jump".to_string(),
            breakdown: BTreeMap::new(),
        }];
        assert!(policy.on_alerts(&again, &players).is_empty());
    }

    #[test]
    fn the_snapshotted_threshold_decides_for_that_event() {
        // The reader snapshots weights and kick_vl together; a flag judged under
        // the old snapshot must not be re-judged by a config edit that landed
        // while the event was being processed.
        let mut cfg = Config::default();
        cfg.kick_vl = 60;
        cfg.bans_file = std::env::temp_dir().join("mac_policy_snapshot_bans.txt");
        cfg.suspects_file = std::env::temp_dir().join("mac_policy_snapshot_suspects.jsonl");
        let mut policy = Policy::new(cfg, None);
        let players = BTreeMap::new();

        let flags = vec![Alert {
            rule: "ROTATION",
            slot: 3,
            session: SessionId(1),
            tick: 5,
            score: 30,
            detail: String::new(),
            breakdown: BTreeMap::new(),
        }];
        // current config says 60: no kick under the snapshot either
        assert!(policy.on_alerts_with(&flags, &players, 60).is_empty());
        // the snapshot taken for this event said 30: it kicks immediately
        assert_eq!(policy.on_alerts_with(&flags, &players, 30).len(), 1);
        // and the config itself was never touched by the lower snapshot
        assert_eq!(policy.cfg.kick_vl, 60);
    }

    #[test]
    fn a_new_session_on_a_kicked_slot_can_be_kicked_again() {
        // The kicked player leaves, an unrelated player takes the seat and
        // reaches the threshold: the old `kicked` entry must not shield him.
        let mut cfg = Config::default();
        cfg.bans_file = std::env::temp_dir().join("mac_policy_session_bans.txt");
        cfg.suspects_file = std::env::temp_dir().join("mac_policy_session_suspects.jsonl");
        let mut policy = Policy::new(cfg, None);
        let players = BTreeMap::new();

        let first = vec![Alert {
            rule: "ROTATION",
            slot: 2,
            session: SessionId(7),
            tick: 1,
            score: 60,
            detail: String::new(),
            breakdown: BTreeMap::new(),
        }];
        assert_eq!(policy.on_alerts(&first, &players).len(), 1);

        let second = vec![Alert {
            rule: "ROTATION",
            slot: 2,
            session: SessionId(8),
            tick: 2,
            score: 60,
            detail: String::new(),
            breakdown: BTreeMap::new(),
        }];
        assert_eq!(
            policy.on_alerts(&second, &players).len(),
            1,
            "the next session on slot 2 was never policed"
        );
    }

    #[test]
    fn a_disconnect_never_kicks() {
        // Regression: the reader used to clear the `kicked` marker while
        // unwinding the disconnect event, so the informational DISCONNECT flag
        // (weight 1, already above the threshold) produced a second kick record
        // for a player the engine had kicked a moment earlier. A departing
        // player must never produce a kick command.
        let mut cfg = Config::default();
        cfg.kick_vl = 60;
        cfg.bans_file = std::env::temp_dir().join("l4ac_policy_disconnect_bans.txt");
        cfg.suspects_file = std::env::temp_dir().join("l4ac_policy_disconnect_suspects.jsonl");
        let mut policy = Policy::new(cfg, None);
        let players = BTreeMap::new();

        let alerts = vec![Alert {
            rule: "DISCONNECT",
            slot: 1,
            session: SessionId(3),
            tick: 8709,
            score: 61,
            detail: "name=x addr=".to_string(),
            breakdown: BTreeMap::new(),
        }];
        assert!(
            policy.on_alerts(&alerts, &players).is_empty(),
            "a disconnect flag must not kick"
        );
        // The slot is still kickable for a real rule afterwards.
        let real = vec![Alert {
            rule: "TELEPORT",
            slot: 1,
            session: SessionId(3),
            tick: 8710,
            score: 62,
            detail: String::new(),
            breakdown: BTreeMap::new(),
        }];
        assert_eq!(policy.on_alerts(&real, &players).len(), 1);
    }

    #[test]
    fn validate_rejects_unusable_values() {
        let mut cfg = Config::default();
        assert!(cfg.validate().is_ok());

        cfg.kick_vl = 0;
        assert!(cfg.validate().is_err(), "kick_vl=0 must be rejected");

        let mut cfg = Config::default();
        cfg.notice = String::new();
        assert!(cfg.validate().is_err(), "empty notice must be rejected");

        let mut cfg = Config::default();
        cfg.notice = "a\nb".to_string();
        assert!(
            cfg.validate().is_err(),
            "control characters must be rejected"
        );

        let mut cfg = Config::default();
        cfg.notice = "x".repeat(121);
        assert!(cfg.validate().is_err(), "overlong notice must be rejected");
    }

    #[test]
    fn failed_config_write_leaves_memory_untouched() {
        // A path that cannot be written (a directory) must not change the live
        // config: otherwise the process and the file disagree after a restart.
        let mut policy = Policy::new(Config::default(), None);
        let before = policy.cfg.kick_vl;

        let mut candidate = policy.cfg.clone();
        candidate.kick_vl = 5;
        let dir = std::env::temp_dir().join("l4ac-config-write-dir");
        let _ = std::fs::create_dir_all(&dir);
        let err = policy.apply_config(candidate, &dir);
        assert!(err.is_err(), "writing over a directory must fail");
        assert_eq!(
            policy.cfg.kick_vl, before,
            "in-memory config changed after a failed save"
        );
    }

    #[test]
    fn invalid_config_is_rejected_before_the_write() {
        let mut policy = Policy::new(Config::default(), None);
        let path = std::env::temp_dir().join("l4ac-invalid-cfg.toml");
        let _ = std::fs::remove_file(&path);
        let mut candidate = policy.cfg.clone();
        candidate.kick_vl = 0;
        assert!(policy.apply_config(candidate, &path).is_err());
        assert!(
            !path.exists(),
            "an invalid config must not be written to disk"
        );
    }
}
