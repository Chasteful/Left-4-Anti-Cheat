// CMD_SEQ - the command number / tick counter must move forward.
//
// Every usercmd carries a monotonically increasing command number and tick
// count. Duplicates, backwards jumps or oversized gaps mean the client replayed
// or forged the command stream (tickbase and cmdnum exploits), or that it is
// sending commands for ticks that have not happened yet.
//
// Three broken sequences within five seconds raise the alert.

use std::collections::HashMap;

use crate::modules::parse::parse_usercmd;
use crate::modules::{Check, Ev, World};
use crate::clock::Stamp;
use crate::detector::{SlotState, EV_USERCMD};

/// Commands whose tick counter may not move by more than this.
const MAX_TICK_STEP: i32 = 8;
/// Broken sequences within this window that raise the alert.
const BAD_SEQS: usize = 3;

#[derive(Default)]
pub struct CmdSeq {
    st: HashMap<u32, St>,
}

#[derive(Default)]
struct St {
    last_n: Option<i32>,
    last_t: Option<i32>,
    bad: Vec<Stamp>,
}

impl Check for CmdSeq {
    fn name(&self) -> &'static str {
        "CMD_SEQ"
    }

    fn observe(
        &mut self,
        ev: &Ev<'_>,
        _slot: &mut SlotState,
        _world: &World,
        _dbg: &mut crate::debug::DebugBook,
    ) -> Option<String> {
        if ev.etype != EV_USERCMD {
            return None;
        }
        let cmd = parse_usercmd(ev.text)?;
        let st = self.st.entry(ev.slot).or_default();

        // Sentinels: the engine emits tick_count == INT_MIN and n == 0 while a
        // level restarts (observed right after `map`). They are not forged
        // commands, so drop the baseline instead of scoring them.
        if cmd.t == i32::MIN || cmd.n == 0 {
            st.last_n = None;
            st.last_t = None;
            return None;
        }

        if let (Some(pn), Some(pt)) = (st.last_n, st.last_t) {
            let dn = cmd.n - pn;
            let dt = cmd.t - pt;
            if dn <= 0 || dt < 0 || dt > MAX_TICK_STEP {
                st.bad.push(ev.now);
            }
        }
        st.last_n = Some(cmd.n);
        st.last_t = Some(cmd.t);
        st.bad.retain(|t| ev.now.since_secs_f32(*t) <= 5.0);
        if st.bad.len() < BAD_SEQS {
            return None;
        }
        let count = st.bad.len();
        st.bad.clear();
        Some(format!(
            "{} broken cmdnum/tick sequences in 5s (n={} t={})",
            count, cmd.n, cmd.t
        ))
    }

    fn forget(&mut self, slot: u32) {
        self.st.remove(&slot);
    }

    fn reset(&mut self) {
        for st in self.st.values_mut() {
            st.last_n = None;
            st.last_t = None;
            st.bad.clear();
        }
    }

    fn clear(&mut self) {
        self.st.clear();
    }
}
