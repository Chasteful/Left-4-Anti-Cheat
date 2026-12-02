// AIM_AT_FIRE - the shot lands on an enemy while the view was nowhere near it.
//
// A silent aimbot rewrites the view angles only for the command that fires, so
// the shot lands on an enemy while the previous command pointed somewhere else.
// mousedx / mousedy are client controlled, which is why this rule checks two
// independent things as well: the aim error must collapse between two
// consecutive commands (previous command 6+ deg off, firing command within 2.5
// deg), and the firing command itself must not carry mouse input.
//
// Every such firing command raises the alert immediately (+1 VL each). The
// 2026-11-29 silent-aim recording produced 10 of these in 1071 s.

use std::collections::HashMap;

use super::parse::{parse_usercmd, wrap_deg, IN_ATTACK};
use super::{Check, Ev, World};
use crate::detector::{SlotState, EV_USERCMD};

/// Aim error on the firing command that counts as "on target".
const ON_TARGET_DEG: f32 = 2.5;
/// Aim error on the previous command that counts as "was looking elsewhere".
const OFF_TARGET_DEG: f32 = 6.0;
/// A turn of at least this many degrees on the firing command also counts as
/// the aim collapsing (covers aimbots that hold the target across commands).
const FIRE_TURN_DEG: f32 = 8.0;
/// Mouse values at or below this are "no mouse input".
const NO_MOUSE: i32 = 2;

#[derive(Default)]
pub struct AimAtFire {
    st: HashMap<u32, St>,
}

#[derive(Default)]
struct St {
    /// aim error of the previous command
    last_aim_err: Option<f32>,
    /// yaw of the previous command
    last_yaw: Option<f32>,
    /// IN_ATTACK state of the previous command
    last_attack: Option<bool>,
}

impl Check for AimAtFire {
    fn name(&self) -> &'static str {
        "AIM_AT_FIRE"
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

        // Rising edge of IN_ATTACK; this rule must not depend on whether the
        // fire rate rule ran first.
        let attack = (cmd.b & IN_ATTACK) != 0;
        let firing = attack && st.last_attack.map(|a| !a).unwrap_or(true);
        st.last_attack = Some(attack);

        let dyaw = st
            .last_yaw
            .replace(cmd.va[1])
            .map(|p| wrap_deg(cmd.va[1] - p).abs())
            .unwrap_or(0.0);

        let me = match slot.eye {
            Some(e) if !world.enemies.is_empty() => e,
            _ => {
                st.last_aim_err = None;
                return None;
            }
        };
        let (best_slot, best) = world.nearest_eye(me.eye, cmd.va)?;
        let prev = st.last_aim_err.replace(best);

        if !firing || best > ON_TARGET_DEG || cmd.md[0].abs() > NO_MOUSE || cmd.md[1].abs() > NO_MOUSE {
            return None;
        }
        let collapsed = prev.map(|p| p >= OFF_TARGET_DEG).unwrap_or(false) || dyaw >= FIRE_TURN_DEG;
        if !collapsed {
            return None;
        }
        Some(format!(
            "shot on slot #{} (eye error {:.1} deg, previous command {:.1} deg, turn {:.1} deg) with no mouse input (md={},{}) n={}",
            best_slot,
            best,
            prev.unwrap_or(-1.0),
            dyaw,
            cmd.md[0],
            cmd.md[1],
            cmd.n
        ))
    }

    fn forget(&mut self, slot: u32) {
        self.st.remove(&slot);
    }

    fn reset(&mut self) {
        for st in self.st.values_mut() {
            st.last_aim_err = None;
            st.last_yaw = None;
            st.last_attack = None;
        }
    }

    fn clear(&mut self) {
        self.st.clear();
    }
}
