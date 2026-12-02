// AIMLOCK - turning onto an enemy without moving the mouse.
//
// Port of Little Anti-Cheat's `is_aimlocking()`: a turn of 20+ degrees that ends
// within 4 degrees of an enemy's eye, carrying no mouse movement, is not
// something a human does - it is the signature of a silent aim / aimbot that
// snaps the view onto the target for the command that fires.
//
// Every single lock raises the alert immediately (+1 VL each). The 2026-11-29
// silent-aim recording produced 21 locks in 1071 s, all with `md=0,0`.
//
// The enemy eye positions come from the 5 Hz server-side sampler, so the rule
// only looks at enemies that were visible to the server within the last 1.5 s.
// Bot slots are included: bots are valid aim targets.

use std::collections::HashMap;

use super::parse::{parse_usercmd, wrap_deg};
use super::{Check, Ev, World};
use crate::detector::{SlotState, EV_USERCMD};

/// Minimum turn that counts as a snap.
const TURN_DEG: f32 = 20.0;
/// How close to the enemy eye the result has to land.
const ON_TARGET_DEG: f32 = 4.0;
/// Mouse values at or below this are "no mouse input".
const NO_MOUSE: i32 = 2;

#[derive(Default)]
pub struct AimLock {
    st: HashMap<u32, St>,
}

#[derive(Default)]
struct St {
    last_yaw: Option<f32>,
}

impl Check for AimLock {
    fn name(&self) -> &'static str {
        "AIMLOCK"
    }

    fn observe(&mut self, ev: &Ev<'_>, slot: &mut SlotState, world: &World) -> Option<String> {
        if ev.etype != EV_USERCMD {
            return None;
        }
        let cmd = parse_usercmd(ev.text)?;
        if cmd.t == i32::MIN || cmd.n == 0 {
            return None;
        }

        let st = self.st.entry(ev.slot).or_default();
        let prev_yaw = st.last_yaw.replace(cmd.va[1])?;
        let dyaw = wrap_deg(cmd.va[1] - prev_yaw);
        if dyaw.abs() < TURN_DEG || cmd.md[0].abs() > NO_MOUSE || cmd.md[1].abs() > NO_MOUSE {
            return None;
        }
        let me = slot.eye?;

        let (eslot, err) = world.nearest_eye(me.eye, cmd.va)?;
        if err >= ON_TARGET_DEG {
            return None;
        }
        Some(format!(
            "turned {:.1} deg straight onto slot #{} (eye error {:.1} deg) with no mouse input (md={},{}) n={}",
            dyaw.abs(), eslot, err, cmd.md[0], cmd.md[1], cmd.n
        ))
    }

    fn forget(&mut self, slot: u32) {
        self.st.remove(&slot);
    }

    fn reset(&mut self) {
        for st in self.st.values_mut() {
            st.last_yaw = None;
        }
    }

    fn clear(&mut self) {
        self.st.clear();
    }
}
