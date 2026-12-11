// CONN_FLOOD - many connect attempts from the same address in a short window.
//
// This is the only rule that looks across slots: it keys on the client address
// rather than the slot, because the point is repeated reconnects (a crash
// exploit, a reconnect loop, or someone probing the ban list).

use std::collections::HashMap;

use super::parse::parse_kv;
use super::{Check, Ev, World};
use crate::clock::Stamp;
use crate::detector::{SlotState, EV_PLAYER_CONNECT};

/// Connect attempts from one address within the window that raise the alert.
const MAX_CONNECTS: usize = 6;
const WINDOW_SECS: f32 = 30.0;

#[derive(Default)]
pub struct ConnFlood {
    /// address -> connect timestamps
    connects: HashMap<String, Vec<Stamp>>,
}

impl Check for ConnFlood {
    fn name(&self) -> &'static str {
        "CONN_FLOOD"
    }

    fn observe(
        &mut self,
        ev: &Ev<'_>,
        _slot: &mut SlotState,
        _world: &World,
        _dbg: &mut crate::debug::DebugBook,
    ) -> Option<String> {
        if ev.etype != EV_PLAYER_CONNECT {
            return None;
        }
        let kv = parse_kv(ev.text);
        let addr = kv.get("addr").copied().unwrap_or("?").to_string();

        let list = self.connects.entry(addr.clone()).or_default();
        list.push(ev.now);
        list.retain(|t| ev.now.since_secs_f32(*t) <= WINDOW_SECS);
        if list.len() <= MAX_CONNECTS {
            return None;
        }
        let count = list.len();
        list.clear();
        Some(format!("{} connects from {} in 30s", count, addr))
    }

    /// Keyed by address, so there is nothing a slot can forget; the whole
    /// table goes away when the rule is disabled.
    fn clear(&mut self) {
        self.connects.clear();
    }
}
