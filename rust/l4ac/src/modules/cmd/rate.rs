// CMD_RATE - a client that sends far more usercmds than the tick rate allows.
//
// The engine runs one command per tick per player; a client asking for four
// commands per tick is either lag-compensating or running a speed/tickbase
// cheat. Two consecutive one-second windows above 1.35x are required so a
// single hitch does not flag anyone.

use std::collections::HashMap;

use crate::modules::parse::parse_kv;
use crate::modules::{Check, Ev, World};
use crate::clock::Stamp;
use crate::detector::{SlotState, EV_USERCMD_BATCH};

#[derive(Default)]
pub struct CmdRate {
    st: HashMap<u32, St>,
}

#[derive(Default)]
struct St {
    cmds: u32,
    /// first event of the current window; `None` until this slot shows up
    started: Option<Stamp>,
    hot_windows: u32,
}

impl Check for CmdRate {
    fn name(&self) -> &'static str {
        "CMD_RATE"
    }

    fn observe(
        &mut self,
        ev: &Ev<'_>,
        _slot: &mut SlotState,
        world: &World,
        _dbg: &mut crate::debug::DebugBook,
    ) -> Option<String> {
        if ev.etype != EV_USERCMD_BATCH {
            return None;
        }
        let kv = parse_kv(ev.text);
        let numcmds: u32 = kv.get("numcmds").and_then(|v| v.parse().ok()).unwrap_or(0);
        let total: u32 = kv.get("total").and_then(|v| v.parse().ok()).unwrap_or(0);
        let dropped: u32 = kv.get("dropped").and_then(|v| v.parse().ok()).unwrap_or(0);

        let st = self.st.entry(ev.slot).or_default();
        let started = *st.started.get_or_insert(ev.now);
        st.cmds = st.cmds.saturating_add(numcmds.max(1));

        let elapsed = ev.now.since_secs_f64(started);
        if elapsed < 1.0 {
            return None;
        }
        let rate = world.tick_rate;
        let ratio = (st.cmds as f64 / elapsed) / rate;
        if ratio >= 1.35 {
            st.hot_windows += 1;
        } else {
            st.hot_windows = 0;
        }
        let hot = st.hot_windows;
        let cmds = st.cmds;
        st.cmds = 0;
        st.started = Some(ev.now);
        if hot < 2 {
            return None;
        }
        st.hot_windows = 0;
        Some(format!(
            "cmd rate {:.2}x expected ({:.1}/s vs {:.1}/s) for {}s, total={} dropped={}",
            ratio,
            cmds as f64 / elapsed,
            rate,
            hot,
            total,
            dropped
        ))
    }

    fn forget(&mut self, slot: u32) {
        self.st.remove(&slot);
    }

    fn clear(&mut self) {
        self.st.clear();
    }
}
