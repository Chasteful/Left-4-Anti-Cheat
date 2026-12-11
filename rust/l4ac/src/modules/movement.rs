// MOVEMENT - sustained movement faster than the game can produce.
//
// Measured from consecutive eye samples: a running survivor sits near 220
// units/s. A charger charge or a tank lunge peaks around 600 for a fraction of
// a second, so ~1.4 s (7 samples at 5 Hz) of consecutive samples above 650 is
// not movement the game can produce - it is a speed hack (TimerSpeed and
// friends) moving the player.

use std::collections::HashMap;

use super::parse::{parse_kv, parse_vec3, EyeSample};
use super::{Check, Ev, World};
use crate::clock::Stamp;
use crate::detector::{SlotState, EV_PLAYER_EYE};

/// Units per second that sustained movement never reaches.
const FAST_UPS: f32 = 650.0;
/// Consecutive fast samples that raise the alert (7 samples at 5 Hz = 1.4 s).
const FAST_SAMPLES: usize = 7;
/// How long a speed sample stays relevant.
const WINDOW_SECS: f32 = 2.0;

#[derive(Default)]
pub struct SpeedHack {
    st: HashMap<u32, St>,
}

#[derive(Default)]
struct St {
    prev: Option<EyeSample>,
    /// (timestamp, units/sec) of the recent samples
    speeds: Vec<(Stamp, f32)>,
}

impl Check for SpeedHack {
    fn name(&self) -> &'static str {
        "MOVEMENT"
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
        let kv = parse_kv(ev.text);
        let eye = parse_vec3(kv.get("eye")?)?;
        let va = kv
            .get("va")
            .and_then(|v| parse_vec3(v))
            .unwrap_or([0.0, 0.0, 0.0]);
        let now = ev.now;
        let sample = EyeSample { at: now, eye, va };

        if slot.bot {
            self.st.remove(&ev.slot);
            return None;
        }

        let st = self.st.entry(ev.slot).or_default();
        if let Some(prev) = st.prev {
            let dt = now.since_secs_f32(prev.at);
            if dt > 0.02 {
                let dx = eye[0] - prev.eye[0];
                let dy = eye[1] - prev.eye[1];
                let dz = eye[2] - prev.eye[2];
                let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                st.speeds.push((now, dist / dt));
            }
        }
        st.prev = Some(sample);
        st.speeds.retain(|s| now.since_secs_f32(s.0) <= WINDOW_SECS);
        if st.speeds.len() < FAST_SAMPLES {
            return None;
        }
        let recent = &st.speeds[st.speeds.len() - FAST_SAMPLES..];
        if !recent.iter().all(|s| s.1 >= FAST_UPS) {
            return None;
        }
        let avg = recent.iter().map(|s| s.1).sum::<f32>() / recent.len() as f32;
        st.speeds.clear();
        Some(format!(
            "{:.0} ups sustained over {} samples (a running survivor is ~220)",
            avg, FAST_SAMPLES
        ))
    }

    fn forget(&mut self, slot: u32) {
        self.st.remove(&slot);
    }

    fn clear(&mut self) {
        self.st.clear();
    }
}
