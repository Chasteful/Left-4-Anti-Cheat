//! One composed debug card per player.
//!
//! Debug mode has to answer "what is this player doing right now" without
//! drowning the operator in raw client commands, so the WebUI shows one card per
//! player and this module owns its content.
//!
//! The baseline fields (identity, movement, rotation, combat counters) are
//! maintained here from the same records detection already runs on. Every rule
//! can add its own section through [`DebugBook::note`], so a rule's reasoning
//! lands in the same card instead of becoming a separate log line — that is the
//! whole point: the operator reads one card and judges the player.
//!
//! Cost: nothing while debug is off. Every hook returns immediately on a
//! disabled book, and switching the mode off drops the per-slot state so a
//! re-enable starts from live data instead of stale counters.

use std::collections::BTreeMap;

use crate::modules::parse::{wrap_deg, Hit, UserCmd, Victim};

/// Section holding the detector's own player identity / violation state.
pub const SECTION_STATUS: &str = "status";
/// Section holding where the player is and where he looks.
pub const SECTION_STATE: &str = "state";
/// Section holding the aggregate combat counters.
pub const SECTION_COMBAT: &str = "combat";

/// One `label: value` row of a card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugField {
    pub section: &'static str,
    pub label: &'static str,
    pub value: String,
}

/// A player's card, exactly as the WebUI renders it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayerDebug {
    pub slot: u32,
    /// `slot 1  name` (name may be empty on a bot or a very fresh connection).
    pub title: String,
    pub tick: u32,
    pub fields: Vec<DebugField>,
}

/// Per-slot accumulator behind one card.
#[derive(Clone, Debug, Default)]
struct SlotDebug {
    name: String,
    tick: u32,
    /// Eye position, and the sample before it (the extension relays PLAYER_EYE
    /// at ~5 Hz, so "previous" is a fifth of a second of movement).
    pos: [f32; 3],
    pos_prev: [f32; 3],
    pos_seen: bool,
    /// View angles of the latest client command, and the one before it.
    va: [f32; 3],
    va_prev: [f32; 3],
    va_seen: bool,
    /// Last mouse delta and button mask, straight from the client command.
    md: [i32; 2],
    buttons: i32,
    /// Combat counters, all from server-confirmed PLAYER_HIT records plus the
    /// client's own IN_ATTACK edges.
    shots: u32,
    /// ticks with IN_ATTACK held: full-auto fires once per tick, so this is the
    /// bullet count, `shots` is only the number of trigger presses
    fire_ticks: u32,
    hits: u32,
    head_hits: u32,
    /// The same hits split by victim kind. A card that shows hundreds of bullets
    /// and zero common-infected hits is the fastest way to spot a collector
    /// regression like the `infected_hurt` key change (2026-12-09).
    player_hits: u32,
    common_hits: u32,
    damage: u32,
    last_hit: String,
    /// Violation level / session / per-rule stacking, refreshed by the detector.
    vl: u32,
    session: u64,
    rules: String,
    /// Rule-owned sections: module -> (label, value), in insertion order.
    extra: BTreeMap<&'static str, Vec<(&'static str, String)>>,
}

/// Debug state of the whole server: one card per slot.
#[derive(Debug, Default)]
pub struct DebugBook {
    enabled: bool,
    slots: BTreeMap<u32, SlotDebug>,
}

impl DebugBook {
    pub fn new() -> DebugBook {
        DebugBook::default()
    }

    /// Turn the mode on or off. Disabling drops every per-slot counter, so a
    /// re-enable never shows numbers from a session that already ended.
    pub fn enable(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            self.slots.clear();
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// One client command: rotation, mouse input and the shot counter.
    pub fn on_usercmd(&mut self, slot: u32, cmd: &UserCmd) {
        if !self.enabled {
            return;
        }
        let st = self.slots.entry(slot).or_default();
        // `rotation prev` is the view on the previous command, so the `turn`
        // line is the per-tick delta a silent snap shows up in.
        if st.va_seen {
            st.va_prev = st.va;
        } else {
            st.va_prev = cmd.va;
            st.va_seen = true;
        }
        st.va = cmd.va;
        st.md = cmd.md;
        st.tick = cmd.t as u32;
        // A shot is the rising edge of IN_ATTACK: while the button stays down a
        // 30 Hz client sends one firing command per tick, not one bullet each.
        let firing = cmd.b & crate::modules::parse::IN_ATTACK != 0;
        if firing {
            st.fire_ticks = st.fire_ticks.saturating_add(1);
            if st.buttons & crate::modules::parse::IN_ATTACK == 0 {
                st.shots = st.shots.saturating_add(1);
            }
        }
        st.buttons = cmd.b;
    }

    /// One eye sample: position (and the movement since the previous sample).
    pub fn on_eye(&mut self, slot: u32, eye: [f32; 3], bot: bool) {
        if !self.enabled {
            return;
        }
        let st = self.slots.entry(slot).or_default();
        if st.pos_seen {
            st.pos_prev = st.pos;
        } else {
            st.pos_prev = eye;
            st.pos_seen = true;
        }
        st.pos = eye;
        if bot && st.name.is_empty() {
            st.name = "bot".to_string();
        }
    }

    /// One server-confirmed hit: hit / headshot counters and the last-shot line.
    pub fn on_hit(&mut self, slot: u32, hit: &Hit<'_>) {
        if !self.enabled {
            return;
        }
        let st = self.slots.entry(slot).or_default();
        st.hits = st.hits.saturating_add(1);
        match hit.victim {
            Victim::Player => st.player_hits = st.player_hits.saturating_add(1),
            Victim::Common => st.common_hits = st.common_hits.saturating_add(1),
            Victim::Unknown => {}
        }
        if hit.hitgroup == 1 {
            st.head_hits = st.head_hits.saturating_add(1);
        }
        st.damage = st.damage.saturating_add(hit.dmg.max(0) as u32);
        // The shot cannot be older than the last command we saw: the server
        // confirms the command the client sent a moment ago.
        let t = st.tick;
        let what = match hit.victim {
            Victim::Player => " (player)",
            Victim::Common => " (common)",
            Victim::Unknown => "",
        };
        // `infected_hurt` carries no weapon id, so the collector sends "?".
        let weapon = if hit.weapon == "?" {
            String::new()
        } else {
            format!(" weapon={}", hit.weapon)
        };
        st.last_hit = if hit.resolved() {
            let dist = dist(hit.aeye, hit.veye);
            format!(
                "t={t} dmg={} hitgroup={}{weapon} tgt={}{what} dist={:.0}u",
                hit.dmg, hit.hitgroup, hit.tgt, dist
            )
        } else {
            format!(
                "t={t} dmg={} hitgroup={}{weapon} tgt={}{what} (no geometry)",
                hit.dmg, hit.hitgroup, hit.tgt
            )
        };
    }

    /// Replace one rule's own `label: value` rows on a player's card. Call
    /// [`DebugBook::clear_section`] first when the rows describe one moment
    /// (the last shot) rather than a running total.
    pub fn note(&mut self, slot: u32, module: &'static str, label: &'static str, value: String) {
        if !self.enabled {
            return;
        }
        let st = self.slots.entry(slot).or_default();
        let rows = st.extra.entry(module).or_default();
        match rows.iter_mut().find(|(l, _)| *l == label) {
            Some((_, v)) => *v = value,
            None => rows.push((label, value)),
        }
    }

    /// Drop a rule's rows, so a card never mixes the current decision with the
    /// previous one (e.g. the numbers of the hit before this one).
    pub fn clear_section(&mut self, slot: u32, module: &'static str) {
        if !self.enabled {
            return;
        }
        if let Some(st) = self.slots.get_mut(&slot) {
            st.extra.remove(module);
        }
    }

    /// Player identity and violation state; the detector calls this once per
    /// event for the slot the event belongs to.
    pub fn set_status(
        &mut self,
        slot: u32,
        name: &str,
        vl: u32,
        session: u64,
        rules: &BTreeMap<String, u32>,
    ) {
        if !self.enabled {
            return;
        }
        let st = self.slots.entry(slot).or_default();
        if !name.is_empty() {
            st.name = name.to_string();
        }
        st.vl = vl;
        st.session = session;
        let mut parts: Vec<String> = rules
            .iter()
            .filter(|(_, v)| **v > 0)
            .map(|(k, v)| format!("{k} {v}"))
            .collect();
        parts.sort();
        st.rules = parts.join(", ");
    }

    /// The slot disconnected: drop its card immediately.
    pub fn forget(&mut self, slot: u32) {
        self.slots.remove(&slot);
    }

    /// New level: positions and angles are rewritten for everybody.
    pub fn reset(&mut self) {
        for st in self.slots.values_mut() {
            st.pos_seen = false;
            st.va_seen = false;
            st.rules.clear();
        }
    }

    /// Compose one card per player, ascending slot order. Empty when disabled.
    pub fn compose(&self) -> Vec<PlayerDebug> {
        if !self.enabled {
            return Vec::new();
        }
        let mut cards: Vec<PlayerDebug> = self
            .slots
            .iter()
            .map(|(slot, st)| PlayerDebug {
                slot: *slot,
                title: card_title(*slot, st),
                tick: st.tick,
                fields: card_fields(st),
            })
            .collect();
        // Most-flagged player first: the card an operator wants is the one with
        // violation level on it, not whichever slot the engine happened to use.
        cards.sort_by(|a, b| {
            let vl = |c: &PlayerDebug| {
                c.fields
                    .iter()
                    .find(|f| f.section == SECTION_STATUS && f.label == "vl")
                    .and_then(|f| f.value.parse::<u32>().ok())
                    .unwrap_or(0)
            };
            vl(b).cmp(&vl(a)).then(a.slot.cmp(&b.slot))
        });
        cards
    }
}

fn card_title(slot: u32, st: &SlotDebug) -> String {
    if st.name.is_empty() {
        format!("slot {slot}")
    } else {
        format!("slot {slot}  {}", st.name)
    }
}

fn card_fields(st: &SlotDebug) -> Vec<DebugField> {
    let mut out: Vec<DebugField> = Vec::new();
    let mut push = |section: &'static str, label: &'static str, value: String| {
        out.push(DebugField {
            section,
            label,
            value,
        })
    };

    push(SECTION_STATUS, "vl", format!("{}", st.vl));
    if !st.rules.is_empty() {
        push(SECTION_STATUS, "rules", st.rules.clone());
    }
    if st.session != 0 {
        push(SECTION_STATUS, "session", format!("{}", st.session));
    }

    if st.pos_seen {
        push(
            SECTION_STATE,
            "pos",
            format!("{:.1} {:.1} {:.1}", st.pos[0], st.pos[1], st.pos[2]),
        );
        push(
            SECTION_STATE,
            "pos prev",
            format!(
                "{:.1} {:.1} {:.1}  (moved {:.1}u)",
                st.pos_prev[0],
                st.pos_prev[1],
                st.pos_prev[2],
                dist(st.pos_prev, st.pos)
            ),
        );
    }
    if st.va_seen {
        push(
            SECTION_STATE,
            "rotation",
            format!("yaw {:+.1}  pitch {:+.1}", st.va[1], st.va[0]),
        );
        push(
            SECTION_STATE,
            "rotation prev",
            format!("yaw {:+.1}  pitch {:+.1}", st.va_prev[1], st.va_prev[0]),
        );
        let dyaw = wrap_deg(st.va[1] - st.va_prev[1]);
        let dpitch = st.va[0] - st.va_prev[0];
        push(
            SECTION_STATE,
            "turn",
            format!("dyaw {dyaw:+.1}  dpitch {dpitch:+.1}"),
        );
        push(
            SECTION_STATE,
            "mouse",
            format!("md {},{}  buttons 0x{:x}", st.md[0], st.md[1], st.buttons),
        );
    }

    push(SECTION_COMBAT, "presses", format!("{}", st.shots));
    push(SECTION_COMBAT, "fire ticks", format!("{}", st.fire_ticks));
    // Split the hit counter by victim kind: a lane of hundreds of bullets with
    // "common 0" means the collector stopped reporting horde damage.
    let unknown = st.hits - st.player_hits - st.common_hits;
    let hits = if st.hits == 0 {
        "0".to_string()
    } else if unknown > 0 {
        format!(
            "{} (player {}, common {}, unknown {unknown})",
            st.hits, st.player_hits, st.common_hits
        )
    } else {
        format!(
            "{} (player {}, common {})",
            st.hits, st.player_hits, st.common_hits
        )
    };
    push(SECTION_COMBAT, "hits", hits);
    push(SECTION_COMBAT, "headshots", format!("{}", st.head_hits));
    let hit_rate = if st.fire_ticks > 0 {
        st.hits as f32 * 100.0 / st.fire_ticks as f32
    } else {
        0.0
    };
    push(
        SECTION_COMBAT,
        "hit rate",
        format!("{hit_rate:.0}% of {} bullet(s)", st.fire_ticks),
    );
    let head_rate = if st.hits > 0 {
        st.head_hits as f32 * 100.0 / st.hits as f32
    } else {
        0.0
    };
    push(
        SECTION_COMBAT,
        "head rate",
        format!("{head_rate:.0}% of {} hits", st.hits),
    );
    push(SECTION_COMBAT, "damage", format!("{}", st.damage));
    if !st.last_hit.is_empty() {
        push(SECTION_COMBAT, "last hit", st.last_hit.clone());
    }

    for (module, rows) in &st.extra {
        for (label, value) in rows {
            push(module, label, value.clone());
        }
    }
    out
}

/// Euclidean distance between two positions, in source units.
fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Serialize the cards for `GET /api/debug`.
///
/// Shape: `[{"slot":1,"title":"slot 1  X","tick":12,"fields":[{"s":"state","k":"pos","v":".."}]}]`
/// — `s` is the section, `k` the label and `v` the value, which is all the
/// WebUI needs to render one card per player.
pub fn players_json(players: &[PlayerDebug]) -> String {
    let mut out = String::with_capacity(64 + players.len() * 256);
    out.push('[');
    for (i, p) in players.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"slot\":{},\"title\":\"{}\",\"tick\":{},\"fields\":[",
            p.slot,
            esc(&p.title),
            p.tick
        ));
        for (j, f) in p.fields.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"s\":\"{}\",\"k\":\"{}\",\"v\":\"{}\"}}",
                f.section,
                f.label,
                esc(&f.value)
            ));
        }
        out.push_str("]}");
    }
    out.push(']');
    out
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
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

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(tick: i32, yaw: f32, pitch: f32, md: [i32; 2], b: i32) -> UserCmd {
        UserCmd {
            n: tick + 1,
            t: tick,
            va: [pitch, yaw, 0.0],
            md,
            b,
            ..Default::default()
        }
    }

    #[test]
    fn a_disabled_book_records_nothing() {
        let mut dbg = DebugBook::new();
        dbg.on_usercmd(1, &cmd(10, 90.0, 0.0, [0, 0], 0));
        dbg.on_eye(1, [1.0, 2.0, 3.0], false);
        dbg.note(1, "AIMBOT", "score", "8/8".to_string());
        assert!(dbg.compose().is_empty());
    }

    #[test]
    fn one_card_carries_position_rotation_and_combat_counters() {
        let mut dbg = DebugBook::new();
        dbg.enable(true);
        dbg.on_usercmd(3, &cmd(100, 10.0, -2.0, [0, 0], 0));
        dbg.on_usercmd(3, &cmd(101, 30.0, -5.0, [12, -3], 1));
        dbg.on_eye(3, [100.0, 200.0, 50.0], false);
        dbg.on_eye(3, [104.0, 205.0, 50.0], false);
        let hit = Hit {
            dmg: 60,
            weapon: "smg",
            hitgroup: 1,
            tgt: 2,
            victim: Victim::Player,
            aeye: [104.0, 205.0, 50.0],
            ava: [0.0, 0.0, 0.0],
            veye: [104.0, 205.0, 100.0],
        };
        dbg.on_hit(3, &hit);
        dbg.set_status(
            3,
            "Alice",
            6,
            7,
            &BTreeMap::from([("AIMBOT".to_string(), 3)]),
        );
        dbg.note(3, "AIMBOT", "verdict", "GLUED".to_string());

        let cards = dbg.compose();
        assert_eq!(cards.len(), 1, "one card per player");
        let card = &cards[0];
        assert_eq!(card.slot, 3);
        assert!(card.title.contains("Alice"), "{}", card.title);
        let get = |label: &str| {
            card.fields
                .iter()
                .find(|f| f.label == label)
                .map(|f| f.value.clone())
                .unwrap_or_else(|| panic!("missing {label}: {:?}", card.fields))
        };
        assert_eq!(get("presses"), "1", "one IN_ATTACK edge");
        assert_eq!(get("hits"), "1 (player 1, common 0)");
        assert_eq!(get("headshots"), "1");
        let head_rate = get("head rate");
        assert!(head_rate.starts_with("100%"), "{head_rate}");
        assert_eq!(get("fire ticks"), "1");
        assert_eq!(get("pos"), "104.0 205.0 50.0");
        assert!(
            get("pos prev").starts_with("100.0 200.0 50.0"),
            "{}",
            get("pos prev")
        );
        assert!(get("pos prev").contains("6.4u"), "{}", get("pos prev"));
        assert_eq!(get("rotation"), "yaw +30.0  pitch -5.0");
        assert_eq!(get("rotation prev"), "yaw +10.0  pitch -2.0");
        assert_eq!(get("turn"), "dyaw +20.0  dpitch -3.0");
        assert!(get("mouse").contains("md 12,-3"), "{}", get("mouse"));
        assert!(get("last hit").contains("tgt=2"), "{}", get("last hit"));
        assert_eq!(get("verdict"), "GLUED");
        assert_eq!(get("vl"), "6");
        assert_eq!(get("rules"), "AIMBOT 3");
    }

    #[test]
    fn clearing_a_section_drops_the_previous_decision() {
        let mut dbg = DebugBook::new();
        dbg.enable(true);
        dbg.note(1, "AIMBOT", "verdict", "GLUED".to_string());
        dbg.note(1, "ROTATION", "last snap", "30 deg".to_string());
        dbg.clear_section(1, "AIMBOT");
        let labels: Vec<&str> = dbg.compose()[0].fields.iter().map(|f| f.label).collect();
        assert!(!labels.contains(&"verdict"), "{labels:?}");
        assert!(labels.contains(&"last snap"), "{labels:?}");
    }

    #[test]
    fn a_common_infected_hit_is_named_and_counted() {
        let mut dbg = DebugBook::new();
        dbg.enable(true);
        // Common infected carry no client slot: `tgt` stays -1 and `vk` is the
        // only victim kind, so the card can tell a horde spray from a duel
        // without the operator decoding the numbers. `infected_hurt` has no
        // weapon id either, so the collector sends "?" and the row drops it.
        dbg.on_hit(
            1,
            &Hit {
                dmg: 36,
                weapon: "?",
                hitgroup: 1,
                tgt: -1,
                victim: Victim::Common,
                aeye: [0.0, 0.0, 64.0],
                ava: [0.0; 3],
                veye: [300.0, 0.0, 64.0],
            },
        );
        let card = &dbg.compose()[0];
        let get = |label: &str| {
            card.fields
                .iter()
                .find(|f| f.label == label)
                .map(|f| f.value.clone())
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        assert_eq!(get("hits"), "1 (player 0, common 1)");
        assert_eq!(get("headshots"), "1");
        let last = get("last hit");
        assert!(last.contains("tgt=-1 (common)"), "{last}");
        assert!(!last.contains("weapon="), "unknown weapon left in: {last}");
        assert!(last.contains("dist=300u"), "{last}");
    }

    #[test]
    fn disabling_drops_stale_state() {
        let mut dbg = DebugBook::new();
        dbg.enable(true);
        dbg.on_hit(
            1,
            &Hit {
                dmg: 10,
                weapon: "smg",
                hitgroup: 2,
                tgt: -1,
                victim: Victim::Unknown,
                aeye: [0.0; 3],
                ava: [0.0; 3],
                veye: [0.0; 3],
            },
        );
        assert_eq!(dbg.compose().len(), 1);
        dbg.enable(false);
        dbg.enable(true);
        assert!(
            dbg.compose().is_empty(),
            "counters must not survive a re-enable"
        );
    }

    #[test]
    fn json_is_escaped() {
        let card = PlayerDebug {
            slot: 2,
            title: "slot 2  \"q\ntest".to_string(),
            tick: 5,
            fields: vec![DebugField {
                section: "state",
                label: "pos",
                value: "1,2,3".to_string(),
            }],
        };
        let json = players_json(&[card]);
        assert!(json.contains("\\\"q\\ntest"), "{json}");
        assert!(
            json.contains("\"s\":\"state\",\"k\":\"pos\",\"v\":\"1,2,3\""),
            "{json}"
        );
        assert!(json.starts_with("[{\"slot\":2,"), "{json}");
    }
}
