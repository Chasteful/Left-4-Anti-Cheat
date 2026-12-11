// TELEPORT - position jumps between the 5 Hz eye samples.
//
// Respawns, ClientCommand exploits and map clipping all show up as a large
// jump between two samples. 700 units covers the fastest legitimate movement
// (a charger pounce peaks around 750, which is why one hit is not enough).

use std::collections::HashMap;

use super::parse::{parse_kv, parse_vec3, EyeSample};
use super::{Check, Ev, World};
use crate::clock::Stamp;
use crate::detector::{SlotState, EV_PLAYER_EYE};

/// Distance in units that no legitimate movement produces between samples.
const JUMP_UNITS: f32 = 700.0;
/// Jumps within this window that raise the alert.
const JUMPS: usize = 2;

#[derive(Default)]
pub struct Teleport {
    st: HashMap<u32, St>,
}

#[derive(Default)]
struct St {
    prev: Option<EyeSample>,
    jumps: Vec<Stamp>,
}

impl Check for Teleport {
    fn name(&self) -> &'static str {
        "TELEPORT"
    }

    fn observe(
        &mut self,
        ev: &Ev<'_>,
        slot: &mut SlotState,
        _world: &World,
        _dbg: &mut crate::debug::DebugBook,
    ) -> Option<String> {
        if ev.etype != EV_PLAYER_EYE {
            return None;
        }
        // Bots are teleported around by the AI on purpose; the server is the
        // source of truth for them and they are never the player we police.
        if slot.bot {
            self.st.remove(&ev.slot);
            return None;
        }
        let kv = parse_kv(ev.text);
        let eye = parse_vec3(kv.get("eye")?)?;
        let va = kv
            .get("va")
            .and_then(|v| parse_vec3(v))
            .unwrap_or([0.0, 0.0, 0.0]);
        let now = ev.now;
        let sample = EyeSample { at: now, eye, va };

        let st = self.st.entry(ev.slot).or_default();
        let mut jumped = 0.0f32;
        if let Some(prev) = st.prev {
            let dt = now.since_secs_f32(prev.at);
            let dx = eye[0] - prev.eye[0];
            let dy = eye[1] - prev.eye[1];
            let dz = eye[2] - prev.eye[2];
            let dist = (dx * dx + dy * dy + dz * dz).sqrt();
            if dt <= 0.6 && dist >= JUMP_UNITS {
                st.jumps.push(now);
                jumped = dist;
            }
        }
        st.prev = Some(sample);
        st.jumps.retain(|t| now.since_secs_f32(*t) <= 10.0);
        if st.jumps.len() < JUMPS {
            return None;
        }
        let count = st.jumps.len();
        st.jumps.clear();
        Some(format!(
            "{} position jumps >=700 units in 10s (last {:.0} units, at {:.0},{:.0},{:.0})",
            count, jumped, eye[0], eye[1], eye[2]
        ))
    }

    fn forget(&mut self, slot: u32) {
        self.st.remove(&slot);
    }

    fn clear(&mut self) {
        self.st.clear();
    }
}
