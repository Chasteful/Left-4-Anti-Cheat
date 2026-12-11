// CMD_FLOOD - a client spamming `ClientCommand` (say, +attack, use, ...).
//
// The engine throttles these itself, so a client that manages more than 25 per
// second for two seconds is bypassing that throttle.

use std::collections::HashMap;

use crate::modules::parse::parse_kv;
use crate::modules::{Check, Ev, World};
use crate::clock::Stamp;
use crate::detector::{SlotState, EV_CLIENT_COMMAND};

/// Commands per second that ordinary play never reaches.
const CMD_PER_SEC: f32 = 25.0;

#[derive(Default)]
pub struct CmdFlood {
    st: HashMap<u32, St>,
}

#[derive(Default)]
struct St {
    count: u32,
    started: Option<Stamp>,
    hot_windows: u32,
}

impl Check for CmdFlood {
    fn name(&self) -> &'static str {
        "CMD_FLOOD"
    }

    fn observe(
        &mut self,
        ev: &Ev<'_>,
        _slot: &mut SlotState,
        _world: &World,
        _dbg: &mut crate::debug::DebugBook,
    ) -> Option<String> {
        if ev.etype != EV_CLIENT_COMMAND {
            return None;
        }
        let kv = parse_kv(ev.text);
        let cmd = kv.get("cmd").copied().unwrap_or("?").to_string();

        let st = self.st.entry(ev.slot).or_default();
        let started = *st.started.get_or_insert(ev.now);
        st.count += 1;
        let elapsed = ev.now.since_secs_f32(started);
        if elapsed < 1.0 {
            return None;
        }
        if (st.count as f32 / elapsed) > CMD_PER_SEC {
            st.hot_windows += 1;
        } else {
            st.hot_windows = 0;
        }
        let hot = st.hot_windows;
        let count = st.count;
        st.count = 0;
        st.started = Some(ev.now);
        if hot < 2 {
            return None;
        }
        st.hot_windows = 0;
        Some(format!(
            "{} client commands in {:.2}s (last cmd={})",
            count, elapsed, cmd
        ))
    }

    fn forget(&mut self, slot: u32) {
        self.st.remove(&slot);
    }

    fn clear(&mut self) {
        self.st.clear();
    }
}
