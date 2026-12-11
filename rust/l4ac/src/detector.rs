// L4AC core: turns raw ring events into alerts.
//
// The detection rules themselves live in `modules/`, one file per rule (see
// `modules.rs` for the list). This file only keeps the bookkeeping that is
// shared by all of them - slot identity, spawn grace, violation levels - and
// fans every event out to the rules.

use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use crate::modules::{self, Check, Ev, World};
use crate::clock::Stamp;

use crate::modules::parse::EyeSample;
use crate::debug::DebugBook;

pub const EV_CLIENT_COMMAND: u16 = 2;
pub const EV_LEVEL_INIT: u16 = 3;
pub const EV_SERVER_ACTIVATE: u16 = 4;
pub const EV_PLAYER_CONNECT: u16 = 5;
pub const EV_PLAYER_DISCONNECT: u16 = 6;
pub const EV_USERCMD_BATCH: u16 = 8;
pub const EV_USERCMD: u16 = 9;
pub const EV_PLAYER_INFO: u16 = 10;
pub const EV_PLAYER_EYE: u16 = 11;
/// Server-confirmed damage dealt by one player (`player_hurt` / `infected_hurt`).
/// The aim rules use it as the combat gate: MX only starts its rotation model
/// after a confirmed attack, not merely because the fire button is held.
pub const EV_PLAYER_HIT: u16 = 12;

/// Identifies one client connection on one slot.
///
/// A slot number is only a seat at the table: the same number is reused by the
/// next player who joins after the previous one left. Everything the detector
/// remembers about a player - violation level, eye baseline, command sequence -
/// belongs to the *session*, never to the seat alone, so a reconnect can be told
/// apart from the previous occupant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(pub u64);

/// Sessions are created here and pushed to the WebUI / policy as events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPhase {
    /// a new connection took the slot; all per-slot history was dropped
    Begin,
    /// the connection ended (disconnect, reconnect, map change, detector start)
    End,
}

/// One session lifecycle step, in ring order, so the WebUI and the punishment
/// path learn about it at exactly the event where it happened.
#[derive(Debug, Clone)]
pub struct SessionEvent {
    pub phase: SessionPhase,
    pub slot: u32,
    pub session: SessionId,
    pub name: String,
    pub addr: String,
    pub steamid: u64,
}

/// One flag of one rule.
#[derive(Debug, Clone)]
pub struct Alert {
    pub rule: &'static str,
    pub slot: u32,
    /// session the flag belongs to; a kick is only ever issued for this session
    pub session: SessionId,
    /// engine tick of the event that produced the flag (0 when unknown)
    pub tick: u32,
    pub score: u32,
    pub detail: String,
    /// every rule and how much VL it has stacked on this slot so far, snapshotted
    /// at the moment this alert fired, so a kick can report the full breakdown
    /// instead of only the last rule that crossed the threshold.
    pub breakdown: BTreeMap<String, u32>,
}

/// Everything the detector itself tracks about one slot. Rule specific state
/// lives inside the rule (`modules/*.rs`), so adding a rule never touches this.
pub struct SlotState {
    pub session: SessionId,
    /// when this session first announced itself (PLAYER_INFO); spawn grace base
    pub joined: Option<Stamp>,
    /// latest 5 Hz eye origin + server-side view angles
    pub eye: Option<EyeSample>,
    /// slot is driven by a bot, not a client: no usercmds, AI teleports
    pub bot: bool,
    pub score: u32,
    /// rule name -> stacked VL for this session; the running per-detection
    /// breakdown so a kick can show exactly which checks contributed.
    pub rule_vl: BTreeMap<String, u32>,
    pub name: String,
    pub addr: String,
    pub steamid: u64,
}

impl SlotState {
    fn new(session: SessionId) -> SlotState {
        SlotState {
            session,
            joined: None,
            eye: None,
            bot: false,
            score: 0,
            rule_vl: BTreeMap::new(),
            name: String::new(),
            addr: String::new(),
            steamid: 0,
        }
    }
}

/// Built-in violation levels. Every one of them can be overridden from the
/// config file (`[weights]` section) or the WebUI, which is why the detector
/// asks `self.weight(rule)` instead of a literal.
///
/// All of them are 1: a rule now fires on every single anomalous command (no
/// "N hits within X seconds" accumulation any more), so one hit costs one VL.
/// The punishment threshold (`[punish] kick_vl`) is what decides how much of a
/// given behaviour is tolerated, not a per-rule multiplier.
pub const DEFAULT_WEIGHTS: &[(&str, u32)] = &[
    ("AIM_STATISTICS", 1),
    ("AIM_COMPLEX", 1),
    ("AIM_ANALYSIS", 1),
    ("AIM_CONSTANT", 1),
    ("AIM_INVALID", 1),
    ("AIM_SMOOTH", 1),
    ("AIM_FACTOR", 1),
    ("AIM_BASIC", 1),
    ("AIMBOT", 1),
    ("AIM_ML_UNUSUAL", 1),
    ("AIM_ML_STRANGE", 1),
    ("AIM_ML_SUSPECTED", 1),
    ("ROTATION", 1),
    ("CMD_SEQ", 1),
    ("CMD_RATE", 1),
    ("CMD_BURST", 1),
    ("FIRE_RATE", 1),
    ("TELEPORT", 1),
    ("MOVEMENT", 1),
    ("CMD_FLOOD", 1),
    ("CONN_FLOOD", 1),
    ("DUCK_DELAY", 1),
    ("DISCONNECT", 1),
];

pub struct Detector {
    /// every rule, see `modules::all()`
    checks: Vec<Box<dyn Check>>,
    /// per check violation weight, keyed by the uppercase rule name; 0 disables
    weights: HashMap<String, u32>,
    slots: HashMap<u32, SlotState>,
    tick_interval: f32,
    /// set by replay mode: the spawn grace window is wall-clock based and a
    /// whole session replays in a few milliseconds
    grace_off: bool,
    /// live mode only: monotonic base for `on_event`'s implicit timestamps
    base: Instant,
    /// last session id handed out; 0 is reserved for "no session"
    next_session: u64,
    /// session lifecycle steps produced since the caller last drained them
    session_events: Vec<SessionEvent>,
    pub alerts: u64,
    /// WebUI debug mode (`debug = true` in configs.toml, or `--debug` on the
    /// CLI): per-player statistics and every rule's reasoning are published into
    /// this book, which the reader turns into feed data once per publish.
    debug: DebugBook,
}

/// Parses "eye=x,y,z va=p,y,r bot=0" of a PLAYER_EYE record.
fn parse_eye(text: &str) -> Option<([f32; 3], [f32; 3], bool)> {
    let kv = modules::parse::parse_kv(text);
    let eye = modules::parse::parse_vec3(kv.get("eye")?)?;
    let va = kv
        .get("va")
        .and_then(|v| modules::parse::parse_vec3(v))
        .unwrap_or([0.0; 3]);
    let bot = kv.get("bot").map(|v| *v == "1").unwrap_or(false);
    Some((eye, va, bot))
}

impl Detector {
    pub fn new(tick_interval: f32) -> Detector {
        let mut weights = HashMap::new();
        for (k, v) in DEFAULT_WEIGHTS {
            weights.insert((*k).to_string(), *v);
        }
        Detector {
            checks: modules::all(),
            weights,
            slots: HashMap::new(),
            tick_interval: if tick_interval > 0.0 {
                tick_interval
            } else {
                1.0 / 30.0
            },
            grace_off: false,
            base: Instant::now(),
            next_session: 0,
            session_events: Vec::new(),
            alerts: 0,
            debug: DebugBook::new(),
        }
    }

    /// Turns the WebUI debug feed on or off. Switching off drops the book, so a
    /// stale card can never be shown after the operator disabled it.
    pub fn set_debug(&mut self, on: bool) {
        self.debug.enable(on);
    }

    pub fn is_debug(&self) -> bool {
        self.debug.is_enabled()
    }

    /// The per-player debug cards last composed by the reader.
    pub fn publish_debug(&self) -> Vec<crate::debug::PlayerDebug> {
        self.debug.compose()
    }

    /// Every slot's current violation level, for offline replays and the UI.
    pub fn scores(&self) -> Vec<(u32, u32)> {
        self.slots.iter().map(|(k, v)| (*k, v.score)).collect()
    }

    /// Offline replays process a whole session in milliseconds, so the spawn
    /// grace window (which is wall-clock based) would suppress every rule.
    pub fn disable_grace(&mut self) {
        self.grace_off = true;
        for st in self.slots.values_mut() {
            st.joined = None;
        }
    }

    /// Violation level awarded by one flag of `rule`.
    #[allow(dead_code)] // kept for symmetry with set_weight(); the fan-out reads the map directly
    pub fn weight(&self, rule: &str) -> u32 {
        *self.weights.get(rule).unwrap_or(&0)
    }

    /// Sets the violation level of a rule; 0 disables the rule.
    ///
    /// Switching a rule off (or back on) drops its buffered state: a window that
    /// was collected while the rule was enabled must not score the moment the
    /// operator re-enables it, and a disabled rule must not keep collecting
    /// history it will never be allowed to report.
    pub fn set_weight(&mut self, rule: &str, vl: u32) {
        let key = rule.to_ascii_uppercase();
        let previous = self.weights.insert(key.clone(), vl);
        let was_disabled = previous == Some(0);
        if was_disabled || vl == 0 {
            for check in self.checks.iter_mut() {
                if check.name() == key {
                    check.clear();
                }
            }
        }
    }

    pub fn apply_weights(&mut self, overrides: &std::collections::HashMap<String, u32>) {
        for (k, v) in overrides {
            self.set_weight(k, *v);
        }
    }

    pub fn score(&self, slot: u32) -> u32 {
        self.slots.get(&slot).map(|s| s.score).unwrap_or(0)
    }

    /// Session currently occupying `slot`, if any.
    pub fn active_session(&self, slot: u32) -> Option<SessionId> {
        self.slots.get(&slot).map(|s| s.session)
    }

    /// Takes every session lifecycle step produced since the last drain.
    pub fn drain_session_events(&mut self) -> Vec<SessionEvent> {
        std::mem::take(&mut self.session_events)
    }

    /// Closes every open session and resets all rules. Used when the producer
    /// goes away: whatever we knew belongs to a server run that is over.
    pub fn end_all_sessions(&mut self) {
        let mut slots: Vec<u32> = self.slots.keys().copied().collect();
        slots.sort_unstable();
        for slot in slots {
            self.end_session(slot);
        }
        for check in self.checks.iter_mut() {
            check.reset();
        }
    }

    /// Starts a new session on `slot`, dropping everything the previous one
    /// accumulated. A `Begin`/`End` pair goes out so the UI and the punishment
    /// path never see two different players share one session.
    fn begin_session(&mut self, slot: u32, name: &str, addr: &str) -> SessionId {
        if let Some(prev) = self.slots.remove(&slot) {
            self.session_events.push(SessionEvent {
                phase: SessionPhase::End,
                slot,
                session: prev.session,
                name: prev.name,
                addr: prev.addr,
                steamid: prev.steamid,
            });
        }
        // Rules key their buffers by slot: a new session must never inherit
        // them. `forget` is exactly the "this seat changed hands" hook.
        for check in self.checks.iter_mut() {
            check.forget(slot);
        }
        self.next_session += 1;
        let session = SessionId(self.next_session);
        let mut state = SlotState::new(session);
        state.name = name.to_string();
        state.addr = addr.to_string();
        self.slots.insert(slot, state);
        self.session_events.push(SessionEvent {
            phase: SessionPhase::Begin,
            slot,
            session,
            name: name.to_string(),
            addr: addr.to_string(),
            steamid: 0,
        });
        session
    }

    /// Session for `slot`, creating one when the join record was missed (a
    /// detector started mid-round, or a truncated ring).
    fn ensure_session(&mut self, slot: u32) -> SessionId {
        match self.slots.get(&slot) {
            Some(st) => st.session,
            None => self.begin_session(slot, "", ""),
        }
    }

    fn end_session(&mut self, slot: u32) {
        if let Some(prev) = self.slots.remove(&slot) {
            self.session_events.push(SessionEvent {
                phase: SessionPhase::End,
                slot,
                session: prev.session,
                name: prev.name,
                addr: prev.addr,
                steamid: prev.steamid,
            });
        }
        for check in self.checks.iter_mut() {
            check.forget(slot);
        }
    }

    /// Fan-out helper: the implicit live timestamp (monotonic ms since the
    /// detector was created).
    fn wall_now(&self) -> Stamp {
        Stamp::from_millis(self.base.elapsed().as_millis() as u64)
    }

    pub fn on_event(&mut self, etype: u16, slot: u32, text: &str) -> Vec<Alert> {
        let now = self.wall_now();
        self.on_event_at(etype, slot, 0, text, now)
    }

    /// Processes one record stamped with `now`. Replay passes the recorded `t`
    /// and the recorded tick, so the outcome has no wall-clock dependency.
    pub fn on_event_at(
        &mut self,
        etype: u16,
        slot: u32,
        tick: u32,
        text: &str,
        now: Stamp,
    ) -> Vec<Alert> {
        let mut out = Vec::new();

        // A new level rewrites ticks and spawn angles for everybody; keeping the
        // old baselines would flag the first commands after `map` as forged.
        // Sessions survive a map change: it is still the same player in the seat.
        if etype == EV_LEVEL_INIT || etype == EV_SERVER_ACTIVATE {
            for check in self.checks.iter_mut() {
                check.reset();
            }
            return out;
        }

        if etype == EV_PLAYER_INFO && slot != u32::MAX {
            let kv = modules::parse::parse_kv(text);
            let name = kv.get("name").copied().unwrap_or("");
            let steamid = kv
                .get("sid")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            // A different SteamID on the same slot is a different client: the
            // engine reported a new connection (or the slot was reused) without
            // us seeing the disconnect. Never score the newcomer with the old
            // player's history.
            let replaced = match self.slots.get(&slot) {
                Some(st) => st.steamid != 0 && steamid != 0 && st.steamid != steamid,
                None => false,
            };
            if replaced || !self.slots.contains_key(&slot) {
                self.begin_session(slot, name, "");
            }
            let st = self.slots.get_mut(&slot).expect("session ensured above");
            if !name.is_empty() {
                st.name = name.to_string();
            }
            if steamid != 0 {
                st.steamid = steamid;
            }
            // The extension re-sends PLAYER_INFO every 5 s (so a detector started
            // mid-round still learns the names). Only the FIRST announcement of a
            // session may start the grace window -- otherwise the grace never
            // expires and the player is never policed at all.
            if st.joined.is_none() {
                st.joined = Some(now);
            }
            return out;
        }

        // A disconnect closes the session whatever the grace window says; only
        // the alert is suppressed for a player who left right after joining. A
        // session that outlives its disconnect would let the next occupant of
        // the slot inherit its history.
        if etype == EV_PLAYER_DISCONNECT {
            let in_grace = slot != u32::MAX
                && !self.grace_off
                && self
                    .slots
                    .get(&slot)
                    .and_then(|s| s.joined)
                    .is_some_and(|joined| now.since(joined) < 5000);
            if !in_grace {
                if let Some(s) = self.slots.get(&slot) {
                    // Bots are engine AI: their despawn is not a client leaving.
                    // The collector no longer relays bot disconnects, but old
                    // recordings (and a collector from before that fix) still
                    // contain them.
                    if !s.name.is_empty() && !s.bot {
                        out.push(Alert {
                            rule: "DISCONNECT",
                            slot,
                            session: s.session,
                            tick,
                            score: s.score,
                            detail: format!("name={} addr={}", s.name, s.addr),
                            breakdown: s.rule_vl.clone(),
                        });
                    }
                }
            }
            // Forget everything: the next player to take this slot must not
            // inherit the previous occupant's score or history.
            self.end_session(slot);
            return out;
        }

        // Server-slotted records (level init, activate, app logs) carry
        // `slot == u32::MAX`; they never open a session.
        if slot != u32::MAX {
            if etype == EV_PLAYER_CONNECT {
                let kv = modules::parse::parse_kv(text);
                let name = kv.get("name").copied().unwrap_or("");
                let addr = kv.get("addr").copied().unwrap_or("?");
                // A connect always starts a fresh session, even when a leftover
                // session still sits on this slot (missed disconnect, reconnect).
                self.begin_session(slot, name, addr);
            } else {
                self.ensure_session(slot);
            }
        }

        // A fresh spawn is noisy: the engine emits tag/VModEnable commands and
        // the spawn camera can swing wildly, which is not player input. Never
        // police the first seconds of a session. The connect record itself is
        // exempt: a connect flood is attacker behaviour, not spawn noise.
        if slot != u32::MAX && !self.grace_off && etype != EV_PLAYER_CONNECT {
            if let Some(joined) = self.slots.get(&slot).and_then(|s| s.joined) {
                if now.since(joined) < 5000 {
                    return out;
                }
            }
        }

        // Identity that rules read from SlotState.
        if etype == EV_PLAYER_EYE {
            if let Some((eye, va, is_bot)) = parse_eye(text) {
                if let Some(st) = self.slots.get_mut(&slot) {
                    st.bot = is_bot;
                    st.eye = Some(EyeSample { at: now, eye, va });
                }
            }
        }

        // Debug cards: the book records what the player is doing right now, so
        // the WebUI can show positions, angles and shot counts without a trace
        // for every single record.
        if self.debug.is_enabled() && slot != u32::MAX {
            match etype {
                EV_USERCMD => {
                    if let Some(c) = modules::parse::parse_usercmd(text) {
                        if c.t != i32::MIN && c.n != 0 {
                            self.debug.on_usercmd(slot, &c);
                        }
                    }
                }
                EV_PLAYER_EYE => {
                    if let Some((eye, _va, is_bot)) = parse_eye(text) {
                        self.debug.on_eye(slot, eye, is_bot);
                    }
                }
                EV_PLAYER_HIT => {
                    if let Some(hit) = modules::parse::parse_hit(text) {
                        self.debug.on_hit(slot, &hit);
                    }
                }
                _ => {}
            }
        }

        // Enemy eyes for the aim rules: everybody but this slot, fresh enough to
        // have been visible to the server a moment ago.
        let enemies: Vec<(u32, EyeSample)> = self
            .slots
            .iter()
            .filter(|(k, _)| **k != slot)
            .filter_map(|(k, s)| s.eye.map(|e| (*k, e)))
            .filter(|(_, e)| now.since_secs_f32(e.at) <= 1.5)
            .collect();
        let world = World {
            enemies,
            tick_rate: 1.0 / self.tick_interval as f64,
        };
        let ev = Ev {
            etype,
            slot,
            tick,
            now,
            text,
        };

        let Detector {
            checks,
            slots,
            weights,
            alerts,
            debug,
            ..
        } = self;
        let state = slots
            .entry(slot)
            .or_insert_with(|| SlotState::new(SessionId(0)));
        for check in checks.iter_mut() {
            let name = check.name();
            let vl = *weights.get(name).unwrap_or(&0);
            // Disabled rule: no observation at all, so it cannot accumulate a
            // window it is not allowed to report.
            if vl == 0 {
                continue;
            }
            let detail = check.observe(&ev, state, &world, debug);
            let Some(detail) = detail else {
                continue;
            };
            state.score = state.score.saturating_add(vl);
            let per = state.rule_vl.entry(name.to_string()).or_insert(0);
            *per = per.saturating_add(vl);
            *alerts += 1;
            out.push(Alert {
                rule: name,
                slot,
                session: state.session,
                tick,
                score: state.score,
                detail,
                breakdown: state.rule_vl.clone(),
            });
        }
        // Status footer for this player's card: level, session and the rules
        // that contributed to it.
        if debug.is_enabled() {
            let rules = state.rule_vl.clone();
            debug.set_status(slot, &state.name, state.score, state.session.0, &rules);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::parse::{IN_ATTACK, IN_BULLRUSH, IN_DUCK};

    #[test]
    fn debug_mode_publishes_a_card_for_the_player() {
        let mut det = Detector::new(1.0 / 30.0);
        det.disable_grace();
        let mut weights = HashMap::new();
        weights.insert("AIMBOT".to_string(), 1);
        det.apply_weights(&weights);
        assert!(det.publish_debug().is_empty(), "debug starts off");

        det.set_debug(true);
        let mut t = 1_000u64;
        let mut tick = 100u32;
        for yaw in [-7.0f32, -5.2, -3.7, -2.5, -1.6, -0.9, -0.4, 0.0] {
            let text = format!(
                "n={} t={tick} va=0,{yaw},0 mv=0,0,0 b=0 i=0 w=0 sub=0 md=0,0",
                tick + 1
            );
            det.on_event_at(
                crate::detector::EV_USERCMD,
                1,
                tick,
                &text,
                Stamp::from_millis(t),
            );
            t += 33;
            tick += 1;
        }
        let alerts = det.on_event_at(
            crate::detector::EV_PLAYER_HIT,
            1,
            tick - 1,
            "dmg=22 weapon=smg hitgroup=2 tgt=2 vk=player aeye=0,0,64 ava=0,0,0 veye=800,0,64",
            Stamp::from_millis(t),
        );
        assert!(
            alerts.is_empty(),
            "one hit is not enough to alert: {alerts:?}"
        );
        let cards = det.publish_debug();
        assert_eq!(cards.len(), 1, "{cards:?}");
        assert_eq!(cards[0].slot, 1);
        // The card carries the player's own numbers; rules may add their own
        // sections on top (none do today, they only take the handle).
        let sections: Vec<&str> = cards[0].fields.iter().map(|f| f.section).collect();
        for want in ["status", "state", "combat"] {
            assert!(sections.contains(&want), "missing {want}: {sections:?}");
        }
        let hits = cards[0]
            .fields
            .iter()
            .find(|f| f.label == "hits")
            .map(|f| f.value.as_str())
            .unwrap_or_else(|| panic!("no hits row: {cards:?}"));
        assert_eq!(hits, "1 (player 1, common 0)", "{hits}");

        det.set_debug(false);
        det.on_event_at(
            crate::detector::EV_PLAYER_HIT,
            1,
            tick - 1,
            "dmg=22 weapon=smg hitgroup=2 tgt=2 vk=player aeye=0,0,64 ava=0,0,0 veye=800,0,64",
            Stamp::from_millis(t),
        );
        assert!(
            det.publish_debug().is_empty(),
            "debug off publishes nothing, not even a stale card"
        );
    }

    #[test]
    fn cmd_rate_flags_sustained_flood() {
        let mut det = Detector::new(1.0 / 30.0);
        det.disable_grace();
        let mut alerts = Vec::new();
        // 4 commands per packet at 30 packets/s = 4x the expected command rate.
        // Deterministic event time: no sleeps, so a slow CI box cannot turn a
        // quiet test into a flood (or vice versa).
        for i in 0..92u64 {
            let now = Stamp::from_millis(1_000 + i * 33);
            alerts.extend(det.on_event_at(
                EV_USERCMD_BATCH,
                1,
                0,
                "numcmds=4 total=4 dropped=0",
                now,
            ));
        }
        assert!(
            alerts.iter().any(|a| a.rule == "CMD_RATE"),
            "expected CMD_RATE, got {:?}",
            alerts.iter().map(|a| a.rule).collect::<Vec<_>>()
        );
        assert!(det.score(1) >= 1, "CMD_RATE now scores 1 VL per alert");
    }

    #[test]
    fn cmd_burst_flags_oversized_batches() {
        let mut det = Detector::new(1.0 / 30.0);
        let mut alerts = Vec::new();
        for _ in 0..3 {
            alerts.extend(det.on_event(EV_USERCMD_BATCH, 2, "numcmds=6 total=9 dropped=0"));
        }
        assert!(alerts.iter().any(|a| a.rule == "CMD_BURST"));
    }

    #[test]
    fn conn_flood_counts_same_address() {
        let mut det = Detector::new(1.0 / 30.0);
        let mut alerts = Vec::new();
        for i in 0..7 {
            alerts.extend(det.on_event(EV_PLAYER_CONNECT, i, "name=bot addr=10.0.0.66:27005"));
        }
        assert!(alerts.iter().any(|a| a.rule == "CONN_FLOOD"));
    }

    #[test]
    fn rotation_flags_unexplained_view_jumps() {
        let mut det = Detector::new(1.0 / 30.0);
        let mut alerts = Vec::new();
        for i in 0..8 {
            let yaw = (i as f32) * 45.0;
            let text = format!(
                "n={} t={} va=0.00,{:.2},0.00 mv=0,0,0 b=0 i=0 w=0 sub=0 md=0,0",
                i + 1,
                i + 1,
                yaw
            );
            alerts.extend(det.on_event(EV_USERCMD, 1, &text));
        }
        assert!(
            alerts.iter().any(|a| a.rule == "ROTATION"),
            "expected ROTATION, got {:?}",
            alerts.iter().map(|a| a.rule).collect::<Vec<_>>()
        );
    }

    #[test]
    fn rotation_ignores_the_join_placeholder_angles() {
        let mut det = Detector::new(1.0 / 30.0);
        let mut alerts = Vec::new();
        // Live captures start with the engine's placeholder view: angles that
        // hover around zero (not exactly zero) for a few commands, then the
        // spawn view arrives with no mouse delta. That step must not read as a
        // silent snap, which is why the fixture does not use exact 0.0 values.
        for (n, yaw) in [(1, 0.0), (2, 0.0008), (3, 89.9959)] {
            let text =
                format!("n={n} t={n} va=-0.0042,{yaw:.4},0.00 mv=0,0,0 b=0 i=0 w=0 sub=0 md=0,0");
            alerts.extend(det.on_event(EV_USERCMD, 1, &text));
        }
        assert!(
            !alerts.iter().any(|a| a.rule == "ROTATION"),
            "the placeholder->spawn step must not alert, got {:?}",
            alerts.iter().map(|a| a.rule).collect::<Vec<_>>()
        );

        // The baseline is now the real view, so a later silent turn still counts.
        alerts.extend(det.on_event(
            EV_USERCMD,
            1,
            "n=4 t=4 va=0.00,180.00,0.00 mv=0,0,0 b=0 i=0 w=0 sub=0 md=0,0",
        ));
        assert!(
            alerts.iter().any(|a| a.rule == "ROTATION"),
            "expected ROTATION after the baseline settled, got {:?}",
            alerts.iter().map(|a| a.rule).collect::<Vec<_>>()
        );
    }

    fn cmd(btns: i32, n: i32) -> String {
        format!(
            "n={} t={} va=0.00,0.00,0.00 mv=0,0,0 b={} i=0 w=0 sub=0 md=0,0",
            n, n, btns
        )
    }

    fn eye(txt: &str) -> String {
        txt.to_string()
    }

    #[test]
    fn teleport_flags_position_jumps() {
        let mut det = Detector::new(1.0 / 30.0);
        let mut hits = 0;
        for x in [0.0f32, 2000.0, 4000.0].iter() {
            hits += det
                .on_event(
                    EV_PLAYER_EYE,
                    1,
                    &eye(&format!("eye={:.1},0,0 va=0,0,0", x)),
                )
                .iter()
                .filter(|a| a.rule == "TELEPORT")
                .count();
        }
        assert_eq!(
            hits, 1,
            "expected one TELEPORT after two jumps, got {}",
            hits
        );
    }

    #[test]
    fn teleport_ignores_walking() {
        let mut det = Detector::new(1.0 / 30.0);
        let mut hits = 0;
        for i in 0..10 {
            hits += det
                .on_event(
                    EV_PLAYER_EYE,
                    1,
                    &eye(&format!("eye={:.1},0,0 va=0,0,0", i as f32 * 20.0)),
                )
                .iter()
                .filter(|a| a.rule == "TELEPORT")
                .count();
        }
        assert_eq!(hits, 0);
    }

    #[test]
    fn bullrush_bit_is_not_evidence() {
        // 2026-11-28: the live client sets bit 22 during normal play and the
        // old DUCK_DELAY rule kicked innocent players at spawn. Keep it quiet.
        let mut det = Detector::new(1.0 / 30.0);
        let mut alerts = Vec::new();
        det.on_event(EV_PLAYER_INFO, 1, "name=test sid=1");
        for n in 1..=10 {
            alerts.extend(det.on_event(EV_USERCMD, 1, &cmd(IN_BULLRUSH, n)));
        }
        assert!(
            alerts.is_empty(),
            "bit 22 raised {:?}",
            alerts.iter().map(|a| a.rule).collect::<Vec<_>>()
        );
        assert_eq!(det.score(1), 0);
    }

    #[test]
    fn spawn_grace_ignores_early_commands() {
        let mut det = Detector::new(1.0 / 30.0);
        det.on_event(EV_PLAYER_INFO, 1, "name=test sid=1");
        // a wall of impossible commands right after the join must not score
        let mut alerts = Vec::new();
        for n in 1..=20 {
            alerts.extend(det.on_event(EV_USERCMD, 1, &cmd(IN_BULLRUSH, n)));
        }
        assert!(alerts.is_empty());
        assert_eq!(det.score(1), 0);
    }

    #[test]
    fn fire_rate_flags_attack_spam() {
        let mut det = Detector::new(1.0 / 30.0);
        let mut alerts = Vec::new();
        // 40 commands in one second: 20 press edges, well above any weapon
        for n in 1..=40 {
            let b = if n % 2 == 0 { 0 } else { IN_ATTACK };
            alerts.extend(det.on_event(EV_USERCMD, 1, &cmd(b, n)));
        }
        assert!(alerts.iter().any(|a| a.rule == "FIRE_RATE"));
    }

    #[test]
    fn normal_buttons_stay_quiet() {
        let mut det = Detector::new(1.0 / 30.0);
        let mut alerts = Vec::new();
        // ~1 second of normal play: duck + one click every 10 commands
        for n in 1..=30 {
            let b = IN_DUCK | if n % 10 == 0 { IN_ATTACK } else { 0 };
            alerts.extend(det.on_event(EV_USERCMD, 1, &cmd(b, n)));
        }
        assert!(
            alerts.is_empty(),
            "normal play raised {:?}",
            alerts.iter().map(|a| a.rule).collect::<Vec<_>>()
        );
    }

    #[test]
    fn cmd_seq_ignores_engine_sentinel_tick() {
        // Observed live: typing `map` made the engine emit t=-2147483648, which the
        // old rule scored as three broken sequences and flagged an innocent player.
        let mut det = Detector::new(1.0 / 30.0);
        let mut alerts = Vec::new();
        for n in [100, 101, 102, 103] {
            let text = format!(
                "n={} t=-2147483648 va=0,0,0 mv=0,0,0 b=0 i=0 w=0 sub=0 md=0,0",
                n
            );
            alerts.extend(det.on_event(EV_USERCMD, 1, &text));
        }
        assert!(
            alerts.is_empty(),
            "sentinel tick raised {:?}",
            alerts.iter().map(|a| a.rule).collect::<Vec<_>>()
        );
        assert_eq!(det.score(1), 0);
    }

    #[test]
    fn level_init_clears_sequence_baseline() {
        let mut det = Detector::new(1.0 / 30.0);
        det.on_event(
            EV_USERCMD,
            1,
            "n=500 t=900 va=0,0,0 mv=0,0,0 b=0 i=0 w=0 sub=0 md=0,0",
        );
        det.on_event(EV_LEVEL_INIT, u32::MAX, "map=c2m2_fairgrounds");
        let mut alerts = Vec::new();
        // after a level change the tick counter restarts from a much lower value
        for n in [1, 2, 3, 4] {
            let text = format!("n={} t={} va=0,0,0 mv=0,0,0 b=0 i=0 w=0 sub=0 md=0,0", n, n);
            alerts.extend(det.on_event(EV_USERCMD, 1, &text));
        }
        assert!(
            alerts.is_empty(),
            "level change raised {:?}",
            alerts.iter().map(|a| a.rule).collect::<Vec<_>>()
        );
    }

    #[test]
    fn cmd_seq_flags_backwards_ticks() {
        let mut det = Detector::new(1.0 / 30.0);
        let mut alerts = Vec::new();
        for n in [10, 9, 8, 7, 6] {
            let text = format!(
                "n={} t={} va=0,0,0 mv=0,0,0 b=0 i=0 w=0 sub=0 md=0,0",
                n,
                n - 1
            );
            alerts.extend(det.on_event(EV_USERCMD, 1, &text));
        }
        assert!(alerts.iter().any(|a| a.rule == "CMD_SEQ"));
    }

    #[test]
    fn normal_usercmds_stay_quiet() {
        let mut det = Detector::new(1.0 / 30.0);
        let mut alerts = Vec::new();
        // Held fire (b=1) while the view drifts and settles like a hand on a
        // mouse: the per-command yaw delta is a sum of slow sways, never a
        // constant robot turn (which the rotation model would rightly flag).
        let mut yaw = 0.0f32;
        for i in 0..200i32 {
            yaw += 0.35 * ((i as f32) * 0.9).sin() + 0.15 * ((i as f32) * 2.3).sin();
            let text = format!(
                "n={} t={} va=0.00,{:.2},0.00 mv=250,0,0 b=1 i=0 w=0 sub=0 md=12,25",
                i, i, yaw
            );
            alerts.extend(det.on_event(EV_USERCMD, 2, &text));
        }
        assert!(
            alerts.iter().all(|a| a.rule == "DISCONNECT"),
            "unexpected alerts for normal usercmds: {:?}",
            alerts.iter().map(|a| a.rule).collect::<Vec<_>>()
        );
    }

    #[test]
    fn normal_play_stays_quiet() {
        let mut det = Detector::new(1.0 / 30.0);
        det.disable_grace();
        let mut alerts = Vec::new();
        // One command per tick (30/s), plus a client command every third tick
        // (10/s): ordinary play. Deterministic event time instead of sleeps so
        // the result never depends on how loaded the test box is.
        for i in 0..400u64 {
            let now = Stamp::from_millis(1_000 + i * 33);
            alerts.extend(det.on_event_at(
                EV_USERCMD_BATCH,
                3,
                0,
                "numcmds=1 total=3 dropped=0",
                now,
            ));
            if i % 3 == 0 {
                alerts.extend(det.on_event_at(EV_CLIENT_COMMAND, 3, 0, "cmd=+attack argc=1", now));
            }
        }
        assert!(
            alerts.iter().all(|a| a.rule == "DISCONNECT"),
            "unexpected alerts for normal play: {:?}",
            alerts.iter().map(|a| a.rule).collect::<Vec<_>>()
        );
    }

    // ---------------------------------------------------------------------
    // PlayerSession isolation: a slot is a seat, not a player.
    // ---------------------------------------------------------------------

    /// Deterministic clock for the session tests: 1000 ms after the detector
    /// started, plus whatever the test asks for.
    fn at(ms: u64) -> Stamp {
        Stamp::from_millis(1000 + ms)
    }

    /// Three eye samples 100 ms apart that make TELEPORT fire exactly once:
    /// 5000 units in 0.1 s is a teleport, but only two speed samples, below
    /// MOVEMENT's seven-sample window.
    fn teleport(det: &mut Detector, slot: u32, tick: u32, at_ms: u64) -> Vec<Alert> {
        let mut out = det.on_event_at(
            EV_PLAYER_EYE,
            slot,
            tick,
            "eye=0,0,0 va=0,0,0 bot=0",
            at(at_ms),
        );
        out.extend(det.on_event_at(
            EV_PLAYER_EYE,
            slot,
            tick + 1,
            "eye=5000,0,0 va=0,0,0 bot=0",
            at(at_ms + 100),
        ));
        out.extend(det.on_event_at(
            EV_PLAYER_EYE,
            slot,
            tick + 2,
            "eye=0,0,0 va=0,0,0 bot=0",
            at(at_ms + 200),
        ));
        out
    }

    #[test]
    fn reconnect_on_same_slot_starts_a_new_session() {
        let mut det = Detector::new(1.0 / 30.0);
        det.on_event_at(
            EV_PLAYER_CONNECT,
            1,
            0,
            "name=alice addr=1.1.1.1:27005",
            at(0),
        );
        let first = det.active_session(1).expect("connect opens a session");
        teleport(&mut det, 1, 1, 10);
        assert_eq!(det.score(1), 1);

        det.on_event_at(EV_PLAYER_DISCONNECT, 1, 2, "slot=1", at(20));
        assert_eq!(det.active_session(1), None, "disconnect closes the session");
        assert_eq!(det.score(1), 0, "the seat is empty again");

        det.on_event_at(
            EV_PLAYER_CONNECT,
            1,
            3,
            "name=bob addr=2.2.2.2:27005",
            at(30),
        );
        let second = det.active_session(1).expect("reconnect opens a session");
        assert_ne!(first, second, "reconnect must not reuse the session id");
        assert_eq!(det.score(1), 0, "bob inherits nothing from alice");

        let alerts = teleport(&mut det, 1, 4, 40);
        assert_eq!(det.score(1), 1);
        assert!(
            alerts.iter().all(|a| a.session == second),
            "alerts belong to bob's session"
        );
    }

    #[test]
    fn second_player_on_same_slot_gets_no_score_or_history() {
        let mut det = Detector::new(1.0 / 30.0);
        det.on_event_at(
            EV_PLAYER_INFO,
            1,
            0,
            "name=cheater sid=76561198000000001",
            at(0),
        );
        teleport(&mut det, 1, 1, 6000);
        teleport(&mut det, 1, 2, 6010);
        assert_eq!(det.score(1), 2);
        let old = det.active_session(1).expect("session");

        det.on_event_at(EV_PLAYER_DISCONNECT, 1, 3, "slot=1", at(6020));

        // The next client on slot 1 announces a different account.
        det.on_event_at(
            EV_PLAYER_INFO,
            1,
            4,
            "name=innocent sid=76561198000000002",
            at(6030),
        );
        let new = det.active_session(1).expect("info opens a session");
        assert_ne!(old, new);
        assert_eq!(det.score(1), 0, "VL leaked across the slot reuse");
        assert_eq!(
            det.slots.get(&1).map(|s| s.steamid),
            Some(76561198000000002),
            "the seat must know the new account"
        );

        // The old player's baselines must be gone too: a silent snap on the
        // first command of the new session is not evidence of anything.
        let alerts = det.on_event_at(
            EV_USERCMD,
            1,
            5,
            "n=1 t=1 va=0.00,180.00,0.00 mv=0,0,0 b=0 i=0 w=0 sub=0 md=0,0",
            at(6040),
        );
        assert!(
            !alerts.iter().any(|a| a.rule == "ROTATION"),
            "aim baseline leaked from the previous session"
        );
    }

    #[test]
    fn new_steamid_without_disconnect_replaces_the_session() {
        // Engine-reported reconnect: same slot, no disconnect record in between.
        let mut det = Detector::new(1.0 / 30.0);
        det.on_event_at(
            EV_PLAYER_INFO,
            2,
            0,
            "name=first sid=76561198000000010",
            at(0),
        );
        teleport(&mut det, 2, 1, 6000);
        assert_eq!(det.score(2), 1);
        let first = det.active_session(2).expect("session");

        det.on_event_at(
            EV_PLAYER_INFO,
            2,
            2,
            "name=second sid=76561198000000011",
            at(6010),
        );
        let second = det.active_session(2).expect("session");
        assert_ne!(first, second, "a new SteamID must start a new session");
        assert_eq!(det.score(2), 0);
    }

    #[test]
    fn invalid_or_missing_steamid_never_merges_sessions() {
        // Bots and the engine's "not logged in" state report sid=0; a slot that
        // never learned an account must still not inherit the last one.
        let mut det = Detector::new(1.0 / 30.0);
        det.on_event_at(EV_PLAYER_INFO, 3, 0, "name=bot sid=0", at(0));
        teleport(&mut det, 3, 1, 6000);
        assert_eq!(det.score(3), 1);

        det.on_event_at(EV_PLAYER_DISCONNECT, 3, 2, "slot=3", at(6010));
        det.on_event_at(EV_PLAYER_INFO, 3, 3, "name=other sid=0", at(6020));
        assert_eq!(det.score(3), 0);
        assert_eq!(det.slots.get(&3).map(|s| s.steamid), Some(0));
    }

    #[test]
    fn bot_sessions_are_tracked_without_a_steamid() {
        let mut det = Detector::new(1.0 / 30.0);
        det.on_event_at(EV_PLAYER_INFO, 4, 0, "name=Nick sid=0", at(0));
        det.on_event_at(EV_PLAYER_EYE, 4, 1, "eye=0,0,0 va=0,0,0 bot=1", at(6000));
        let session = det.active_session(4).expect("bot gets a session");
        assert!(session.0 > 0);
        assert_eq!(det.slots.get(&4).map(|s| s.bot), Some(true));
        // AI teleports must not be scored even after the session is known.
        det.on_event_at(EV_PLAYER_EYE, 4, 2, "eye=5000,0,0 va=0,0,0 bot=1", at(6100));
        det.on_event_at(EV_PLAYER_EYE, 4, 3, "eye=0,0,0 va=0,0,0 bot=1", at(6200));
        assert_eq!(det.score(4), 0);
    }

    #[test]
    fn begin_and_end_session_events_are_reported_in_order() {
        let mut det = Detector::new(1.0 / 30.0);
        det.on_event_at(EV_PLAYER_CONNECT, 1, 0, "name=alice addr=a:1", at(0));
        let begin = det.drain_session_events();
        assert_eq!(begin.len(), 1);
        assert_eq!(begin[0].phase, SessionPhase::Begin);
        assert_eq!(begin[0].slot, 1);

        det.on_event_at(EV_PLAYER_CONNECT, 1, 1, "name=bob addr=b:2", at(10));
        let events = det.drain_session_events();
        assert_eq!(events.len(), 2, "reconnect emits End then Begin");
        assert_eq!(events[0].phase, SessionPhase::End);
        assert_eq!(events[0].name, "alice");
        assert_eq!(events[1].phase, SessionPhase::Begin);
        assert_eq!(events[1].name, "bob");
        assert_eq!(events[0].session, begin[0].session);
        assert_ne!(events[1].session, begin[0].session);
    }

    #[test]
    fn ending_all_sessions_drops_every_seat() {
        let mut det = Detector::new(1.0 / 30.0);
        det.on_event_at(EV_PLAYER_INFO, 1, 0, "name=a sid=76561198000000020", at(0));
        det.on_event_at(EV_PLAYER_INFO, 2, 1, "name=b sid=76561198000000021", at(10));
        teleport(&mut det, 1, 2, 6000);
        assert_eq!(det.score(1), 1);

        det.end_all_sessions();
        assert!(det.active_session(1).is_none());
        assert!(det.active_session(2).is_none());
        assert_eq!(det.score(1), 0);
    }

    #[test]
    fn disabled_rule_neither_scores_nor_collects_state() {
        let mut det = Detector::new(1.0 / 30.0);
        det.set_weight("TELEPORT", 0);
        let alerts = teleport(&mut det, 1, 1, 0);
        assert!(alerts.is_empty(), "disabled rule fired");
        assert_eq!(det.score(1), 0);

        det.set_weight("TELEPORT", 1);
        let alerts = teleport(&mut det, 1, 2, 10);
        assert!(
            alerts.iter().any(|a| a.rule == "TELEPORT"),
            "re-enabled rule did not fire"
        );
    }
}
