// ROTATION - view angle jumps the mouse input cannot explain.
//
// A human cannot turn 30+ degrees with |mousedy| <= 1, but a setang / silent
// aim / aimbot packet can: the cheat rewrites the angles of the firing command
// and leaves the mouse deltas at zero (observed live: `md=0,0` on every shot
// while real mouse movement shows values in the tens).
//
// Every single such jump raises the alert immediately,so a cheater crosses a 60 VL threshold within
// seconds while a human player matches essentially never.

use std::collections::HashMap;

use crate::modules::parse::{parse_usercmd, wrap_deg};
use crate::modules::{Check, Ev, World};
use crate::detector::{SlotState, EV_USERCMD};

/// Degrees of turn that no single command can produce without mouse input.
const SNAP_DEG: f32 = 30.0;
/// Mouse values at or below this are "no mouse input".
const NO_MOUSE: i32 = 1;
/// The view stays around (0,0) until the client receives its spawn orientation.
const PLACEHOLDER_DEG: f32 = 1.0;

#[derive(Default)]
pub struct Rotation {
    st: HashMap<u32, St>,
}

#[derive(Default)]
struct St {
    /// Previous (pitch, yaw). Pitch is only kept so the join placeholder below
    /// can be recognised: the angle step itself is measured on yaw alone.
    last_va: Option<(f32, f32)>,
}

impl Check for Rotation {
    fn name(&self) -> &'static str {
        "ROTATION"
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
        // The engine uses tick_count == INT_MIN while a level starts; those
        // commands carry no meaningful angles.
        if cmd.t == i32::MIN || cmd.n == 0 {
            return None;
        }

        let st = self.st.entry(ev.slot).or_default();
        let prev = st.last_va.replace((cmd.va[0], cmd.va[1]))?;
        // A joining client reports the engine's placeholder view, angles that
        // hover around (0,0), until the server assigns its spawn orientation;
        // that assignment lands on the next command without any mouse delta.
        // Observed live in every legit capture: va=0.00,0.00,0.00 for a few
        // commands, then 0.00,90.00,0.00 with md=0,0. Turning away from the
        // placeholder is not a snap, so it only becomes the new baseline. A
        // cheat that never once left due north would lose this single snap; the
        // next one is measured from the real view and still counts.
        if prev.0.abs() <= PLACEHOLDER_DEG && wrap_deg(prev.1).abs() <= PLACEHOLDER_DEG {
            return None;
        }
        let dyaw = wrap_deg(cmd.va[1] - prev.1);
        let adyaw = dyaw.abs();
        if adyaw < SNAP_DEG || cmd.md[0].abs() > NO_MOUSE || cmd.md[1].abs() > NO_MOUSE {
            return None;
        }
        Some(format!(
            "view jumped {:.1} deg ({:.1} -> {:.1}) with no mouse input (md={},{}) n={} t={}",
            adyaw, prev.1, cmd.va[1], cmd.md[0], cmd.md[1], cmd.n, cmd.t
        ))
    }

    fn forget(&mut self, slot: u32) {
        self.st.remove(&slot);
    }

    fn reset(&mut self) {
        for st in self.st.values_mut() {
            st.last_va = None;
        }
    }

    fn clear(&mut self) {
        self.st.clear();
    }
}
