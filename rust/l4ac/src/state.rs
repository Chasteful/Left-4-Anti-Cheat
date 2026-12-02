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
}

/// Identity of one player slot, learned from the extension's PLAYER_INFO event.
#[derive(Clone, Default)]
pub struct PlayerMeta {
    pub name: String,
    pub steamid: u64,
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
        }
    }

    pub fn push_event(&mut self, etype: u16, slot: u32, tick: u32, ts: u64, text: String) -> u64 {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        if self.events.len() == MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(Event { seq, etype, slot, tick, ts, text });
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

    pub fn push_alert(&mut self, rule: &'static str, slot: u32, score: u32, detail: String, ts: u64) {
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
        });
    }
}
