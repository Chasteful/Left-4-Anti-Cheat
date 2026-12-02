// MOVE_SPOOF - movement input above the engine clamp.
//
// The engine clamps forwardmove / sidemove / upmove to +/-450 before it runs
// movement. A command carrying more than that can only come from a spoofed
// usercmd (speed hack, bhop script writing raw input). 2 units of slack: the
// clamp travels through float and packet quantisation, and the observed cheat
// sent 469 / 500+ while a stock client stays at or below 450.

use super::parse::parse_usercmd;
use super::{Check, Ev, World};
use crate::detector::{SlotState, EV_USERCMD};

/// Engine clamp (450) plus float/packet rounding slack.
const CLAMP_SLACK: f32 = 452.0;

pub struct MoveSpoof;

impl Check for MoveSpoof {
    fn name(&self) -> &'static str {
        "MOVE_SPOOF"
    }

    fn observe(&mut self, ev: &Ev<'_>, slot: &mut SlotState, _world: &World) -> Option<String> {
        if ev.etype != EV_USERCMD {
            return None;
        }
        let cmd = parse_usercmd(ev.text)?;
        if cmd.mv[0].abs() <= CLAMP_SLACK && cmd.mv[1].abs() <= CLAMP_SLACK {
            return None;
        }
        Some(format!(
            "usercmd move ({:.1},{:.1},{:.1}) exceeds engine clamp, n={} t={} score={}",
            cmd.mv[0], cmd.mv[1], cmd.mv[2], cmd.n, cmd.t, slot.score
        ))
    }
}
