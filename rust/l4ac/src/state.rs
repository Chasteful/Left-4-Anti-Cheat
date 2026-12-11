// Shared, bounded in-memory state between the shared memory reader thread and
// the HTTP API. Everything is kept in one mutex: the reader is the only writer
// and it runs at ~50 Hz, so contention is not a concern.

use std::collections::{BTreeMap, VecDeque};

pub const MAX_EVENTS: usize = 2000;
pub const MAX_ALERTS: usize = 500;
#[derive(Clone)]
pub struct Event {
    pub seq: u64,
    pub etype: u16,
    pub slot: u32,
    pub tick: u32,
    pub ts: u64,
    pub text: String,
}

#[derive(Clone)]
pub struct AlertRec {
    pub seq: u64,
    pub ts: u64,
    pub rule: String,
    pub slot: u32,
    pub score: u32,
    pub detail: String,
    /// rule -> stacked VL snapshotted when this alert fired, so the UI can show
    /// every detection that contributed rather than only the last one.
    pub breakdown: BTreeMap<String, u32>,
}

/// Identity of one player slot, learned from the extension's PLAYER_INFO event.
#[derive(Clone, Default)]
pub struct PlayerMeta {
    pub name: String,
    pub steamid: u64,
    /// The slot is driven by the engine's AI (`player_info_t.fakeplayer`, relayed
    /// as `bot=1` in PLAYER_EYE). Bots have no SteamID and no aim of their own,
    /// so the feed does not list them as clients.
    pub bot: bool,
}

#[derive(Clone, Default)]
pub struct ServerInfo {
    pub map: String,
    pub tick: u32,
    pub players: u32,
    pub max_clients: u32,
    pub interval: f32,
    pub written: u64,
    pub dropped: u64,
    pub events_seen: u64,
    pub producer_pid: u32,
    /// records the consumer had to skip because their header did not decode
    pub corrupt: u64,
    /// producer stopped heartbeating (server exited or hung)
    pub stale: bool,
}

/// One punishment entry, mirrored into the UI so an operator can see who was
/// removed, by which check, at which violation level.
#[derive(Clone)]
pub struct KickRec {
    pub ts: u64,
    pub slot: u32,
    pub name: String,
    pub steamid: u64,
    pub vl: u32,
    pub check: String,
    pub reason: String,
    /// rule -> stacked VL at kick time: every detection that pushed the player
    /// over the threshold, not only the last flag.
    pub breakdown: BTreeMap<String, u32>,
}

pub struct Shared {
    pub seq: u64,
    pub info: ServerInfo,
    pub events: VecDeque<Event>,
    pub alerts: VecDeque<AlertRec>,
    pub players: BTreeMap<u32, PlayerMeta>,
    /// slot -> current violation level (live, reset when the slot is freed)
    pub vl: BTreeMap<u32, u32>,
    /// slot -> detector session id, so a UI row can never mix two connections
    pub sessions: BTreeMap<u32, u64>,
    pub kicks: VecDeque<KickRec>,
    /// whether WebUI debug mode is on (config file, `--debug`, or the UI switch)
    pub debug_on: bool,
    /// slot-ordered debug cards, composed from the detector's debug book. Empty
    /// unless debug mode is on; the UI swaps the event feed for these.
    pub debug: Vec<crate::debug::PlayerDebug>,
}

impl Shared {
    pub fn new() -> Shared {
        Shared {
            seq: 0,
            info: ServerInfo::default(),
            events: VecDeque::with_capacity(MAX_EVENTS),
            alerts: VecDeque::with_capacity(MAX_ALERTS),
            players: BTreeMap::new(),
            vl: BTreeMap::new(),
            sessions: BTreeMap::new(),
            kicks: VecDeque::with_capacity(MAX_ALERTS),
            debug_on: false,
            debug: Vec::new(),
        }
    }

    /// Publishes (or clears) the debug cards. Bumps `seq` so a polling UI sees
    /// the change even when no collector record arrived in between.
    pub fn set_debug(&mut self, on: bool, cards: Vec<crate::debug::PlayerDebug>) {
        self.debug_on = on;
        self.debug = cards;
        self.seq = self.seq.wrapping_add(1);
    }

    pub fn push_event(&mut self, etype: u16, slot: u32, tick: u32, ts: u64, text: String) -> u64 {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        if self.events.len() == MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(Event {
            seq,
            etype,
            slot,
            tick,
            ts,
            text,
        });
        seq
    }

    pub fn set_player(&mut self, slot: u32, name: String, steamid: u64) {
        let e = self.players.entry(slot).or_default();
        if !name.is_empty() {
            e.name = name;
        }
        if steamid != 0 {
            e.steamid = steamid;
        }
    }

    /// Marks whether the slot is an engine bot. Kept separate from `set_player`
    /// because the flag arrives with the 5 Hz PLAYER_EYE stream (the eye snapshot
    /// is the only place the extension reads `player_info_t.fakeplayer`).
    pub fn set_player_bot(&mut self, slot: u32, bot: bool) {
        let e = self.players.entry(slot).or_default();
        e.bot = bot;
    }

    pub fn remove_player(&mut self, slot: u32) {
        self.players.remove(&slot);
        self.vl.remove(&slot);
        self.sessions.remove(&slot);
    }

    /// A new session took the slot: the previous player's row (name, SteamID,
    /// violation level) must disappear before the new one announces itself.
    pub fn begin_session(&mut self, slot: u32, session: u64) {
        self.remove_player(slot);
        self.sessions.insert(slot, session);
    }

    /// The session on this slot ended: drop the row if it still belongs to it.
    pub fn end_session(&mut self, slot: u32, session: u64) {
        if self.sessions.get(&slot).is_some_and(|s| *s == session) {
            self.remove_player(slot);
        }
    }

    pub fn set_vl(&mut self, slot: u32, vl: u32) {
        if vl == 0 {
            self.vl.remove(&slot);
        } else {
            self.vl.insert(slot, vl);
        }
    }

    pub fn push_kick(&mut self, rec: KickRec) {
        if self.kicks.len() == MAX_ALERTS {
            self.kicks.pop_front();
        }
        self.kicks.push_back(rec);
    }

    pub fn push_alert(
        &mut self,
        rule: &'static str,
        slot: u32,
        score: u32,
        detail: String,
        breakdown: BTreeMap<String, u32>,
        ts: u64,
    ) {
        if self.alerts.len() == MAX_ALERTS {
            self.alerts.pop_front();
        }
        self.alerts.push_back(AlertRec {
            seq: self.seq,
            ts,
            rule: rule.to_string(),
            slot,
            score,
            detail,
            breakdown,
        });
    }
}
