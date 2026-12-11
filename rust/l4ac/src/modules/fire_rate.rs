// FIRE_RATE - more shots per second than any weapon can cycle.
//
// Without weapon-fire hooks the best proxy is the rate of IN_ATTACK rising
// edges. The fastest L4D2 weapons (SMG / silenced SMG) cycle around 13
// rounds/s, so 16 presses within one second cannot come from a real weapon.

use std::collections::HashMap;

use super::parse::{parse_usercmd, IN_ATTACK};
use super::{Check, Ev, World};
use crate::clock::Stamp;
use crate::detector::{SlotState, EV_USERCMD};

/// Firing edges within one second that raise the alert.
const EDGES: usize = 16;

#[derive(Default)]
pub struct FireRate {
    st: HashMap<u32, St>,
}

#[derive(Default)]
struct St {
    edges: Vec<Stamp>,
    last_attack: Option<bool>,
}

impl Check for FireRate {
    fn name(&self) -> &'static str {
        "FIRE_RATE"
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

        let attack = (cmd.b & IN_ATTACK) != 0;
        if let Some(prev) = st.last_attack {
            if !prev && attack {
                st.edges.push(ev.now);
            }
        }
        st.last_attack = Some(attack);
        st.edges.retain(|t| ev.now.since_secs_f32(*t) <= 1.0);
        if st.edges.len() < EDGES {
            return None;
        }
        let count = st.edges.len();
        st.edges.clear();
        Some(format!(
            "{} IN_ATTACK presses in 1s (last weapon={} n={})",
            count, cmd.w, cmd.n
        ))
    }

    fn forget(&mut self, slot: u32) {
        self.st.remove(&slot);
    }

    fn clear(&mut self) {
        self.st.clear();
    }
}
