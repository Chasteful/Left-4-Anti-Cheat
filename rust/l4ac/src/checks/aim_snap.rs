// AIM_SNAP - view angle jumps the mouse input cannot explain.
//
// A human cannot turn 30+ degrees with |mousedy| <= 1, but a setang / silent
// aim / aimbot packet can: the cheat rewrites the angles of the firing command
// and leaves the mouse deltas at zero (observed live: `md=0,0` on every shot
// while real mouse movement shows values in the tens).
//
// Every single such jump raises the alert immediately (+1 VL each); there is no
// accumulation window any more. In the 2026-11-29 silent-aim recording this
// matched 408 commands in 1071 s, so a cheater crosses a 60 VL threshold within
// seconds while a human player matches essentially never.

use std::collections::HashMap;

use super::parse::{parse_usercmd, wrap_deg};
use super::{Check, Ev, World};
use crate::detector::{SlotState, EV_USERCMD};

/// Degrees of turn that no single command can produce without mouse input.
const SNAP_DEG: f32 = 30.0;
/// Mouse values at or below this are "no mouse input".
const NO_MOUSE: i32 = 1;

#[derive(Default)]
pub struct AimSnap {
    st: HashMap<u32, St>,
}

#[derive(Default)]
struct St {
    last_yaw: Option<f32>,
}

impl Check for AimSnap {
    fn name(&self) -> &'static str {
        "AIM_SNAP"
    }

    fn observe(&mut self, ev: &Ev<'_>, _slot: &mut SlotState, _world: &World) -> Option<String> {
        if ev.etype != EV_USERCMD {
            return None;
        }
        let cmd = parse_usercmd(ev.text)?;
        // The engine uses tick_count == INT_MIN while a level starts; those
        // commands carry no meaningful angles.
        if cmd.t == i32::MIN || cmd.n == 0 {
            return None;
        }

        let st = self.st.entry(ev.slot).or_default();
        let prev_yaw = st.last_yaw.replace(cmd.va[1])?;
        let dyaw = wrap_deg(cmd.va[1] - prev_yaw);
        let adyaw = dyaw.abs();
        if adyaw < SNAP_DEG || cmd.md[0].abs() > NO_MOUSE || cmd.md[1].abs() > NO_MOUSE {
            return None;
        }
        Some(format!(
            "view jumped {:.1} deg ({:.1} -> {:.1}) with no mouse input (md={},{}) n={} t={}",
            adyaw, prev_yaw, cmd.va[1], cmd.md[0], cmd.md[1], cmd.n, cmd.t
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
