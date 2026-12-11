// CMD_BURST - oversized usercmd packets.
//
// A normal client sends one, occasionally two or three, commands per packet
// (the extra ones are redundant re-sends after packet loss). Six or more in the
// same packet, three times within five seconds, is what backlog / tickbase
// cheats look like.

use std::collections::HashMap;

use crate::modules::parse::parse_kv;
use crate::modules::{Check, Ev, World};
use crate::clock::Stamp;
use crate::detector::{SlotState, EV_USERCMD_BATCH};

/// Commands in one packet that count as oversized.
const BURST_CMDS: u32 = 6;
/// How many oversized packets within `WINDOW` raise the alert.
const BURSTS: usize = 3;

#[derive(Default)]
pub struct CmdBurst {
    st: HashMap<u32, Vec<Stamp>>,
}

impl Check for CmdBurst {
    fn name(&self) -> &'static str {
        "CMD_BURST"
    }

    fn observe(
        &mut self,
        ev: &Ev<'_>,
        _slot: &mut SlotState,
        _world: &World,
        _dbg: &mut crate::debug::DebugBook,
    ) -> Option<String> {
        if ev.etype != EV_USERCMD_BATCH {
            return None;
        }
        let kv = parse_kv(ev.text);
        let numcmds: u32 = kv.get("numcmds").and_then(|v| v.parse().ok()).unwrap_or(0);

        let bursts = self.st.entry(ev.slot).or_default();
        if numcmds >= BURST_CMDS {
            bursts.push(ev.now);
        }
        bursts.retain(|t| ev.now.since_secs_f32(*t) <= 5.0);
        if bursts.len() < BURSTS {
            return None;
        }
        let count = bursts.len();
        bursts.clear();
        Some(format!(
            "{} oversized usercmd batches in 5s (last numcmds={})",
            count, numcmds
        ))
    }

    fn forget(&mut self, slot: u32) {
        self.st.remove(&slot);
    }

    fn clear(&mut self) {
        self.st.clear();
    }
}
