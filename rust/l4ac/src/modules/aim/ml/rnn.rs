// AIM_ML_* - port of MX's `AimMLCheck` + `RNN1Module` rotation model.
//
// MX feeds the last 150 rotation deltas of a combat window into a small
// Bi-LSTM (`m1-rnn.dat`, Millennium v6 checkpoint: 16 inputs, 48 hidden,
// 2 layers, attention pooling, sigmoid head) and raises a single alert tier
// from the resulting probability: >0.60 unusual, >0.70 strange, >0.80 (and
// >0.90) suspected. The model sees nothing but the yaw/pitch delta stream, so
// it catches aim bots that smooth or script turns without tripping the
// per-delta heuristics in `modules/aim/`.
//
// L4D2 mapping (same convention as the `modules/aim/` rules):
//   dx = wrap_deg(va[1] - prev_va[1])   signed yaw delta
//   dy = va[0] - prev_va[0]             signed pitch delta
//
// Deliberate divergences from MX:
//   * The combat window is opened by server-confirmed damage (`PLAYER_HIT`,
//     from `player_hurt`/`infected_hurt`), not by the attack button and not by
//     a per-click `USE_ENTITY` packet. L4D2 fire is a held bit and the engine
//     acknowledges damage, not intent, so a player who fires into a wall or
//     spins while missing never enters the window. This is the fix for the
//     false positive the first real capture exposed (a 27 s clip of wild
//     firing with no hits was scored 65 %/81 %).
//   * MX reports one alert per batch at its highest tier. L4AC weights are per
//     rule, so the tiers are split into three rules with disjoint probability
//     ranges (`AIM_ML_UNUSUAL` 0.60-0.70, `AIM_ML_STRANGE` 0.70-0.80,
//     `AIM_ML_SUSPECTED` >0.80). Exactly one of them can fire per batch, so
//     the total VL per 150 scored commands stays the same as MX's tiered
//     punish, and an operator can still weight the tiers differently.
//   * The model asset is embedded in the binary (`crate::modules::aim::ml`); no data path.
//   * A level change forgets the damage window and the buffered deltas, like
//     every other aim rule.
//
// Each rule keeps its own per-slot window (the bot is scored independently by
// each tier, exactly like the sub-checks in `modules/aim/`).

use std::collections::HashMap;

use crate::modules::aim::ml;
use crate::modules::parse::{parse_usercmd, wrap_deg};
use crate::modules::{Check, Ev, World};
use crate::clock::Stamp;
use crate::detector::{SlotState, EV_PLAYER_HIT, EV_USERCMD};

/// Rotation deltas are only buffered this long after the last confirmed hit
/// (ms); matches the `modules/aim/` combat window and MX's 3000 ms attack freshness.
const COMBAT_WINDOW_MS: u64 = 3_500;
/// The model's batch size: MX scores exactly this many deltas at a time.
const WINDOW_SIZE: usize = 150;

/// Per-slot damage gate + delta buffer for one tier.
#[derive(Default)]
struct Window {
    last_va: Option<[f32; 3]>,
    last_hit: Option<Stamp>,
    deltas: Vec<(f64, f64)>,
}

impl Window {
    /// Server-confirmed damage opens (or refreshes) the combat window.
    fn on_hit(&mut self, now: Stamp) {
        self.last_hit = Some(now);
    }

    /// Returns the model probability once a full 150-delta batch is complete.
    fn push(&mut self, ev: &Ev<'_>) -> Option<f64> {
        let cmd = parse_usercmd(ev.text)?;
        if cmd.t == i32::MIN || cmd.n == 0 {
            return None;
        }

        // Baseline is maintained every command, combat or not, so the first
        // in-combat delta is measured from the last pre-combat view angle.
        let prev = self.last_va.replace(cmd.va);

        let in_combat = self
            .last_hit
            .map(|h| ev.now.since(h) <= COMBAT_WINDOW_MS)
            .unwrap_or(false);
        if !in_combat {
            // MX clears its rotation buffer on the first rotation after the
            // window lapses; do the same so stale deltas cannot complete a
            // batch minutes later.
            self.deltas.clear();
            return None;
        }

        let prev = prev?;
        let dx = wrap_deg(cmd.va[1] - prev[1]) as f64;
        let dy = (cmd.va[0] - prev[0]) as f64;
        self.deltas.push((dx, dy));
        if self.deltas.len() < WINDOW_SIZE {
            return None;
        }

        let batch: Vec<(f64, f64)> = self.deltas.drain(..WINDOW_SIZE).collect();
        let model = ml::model()?;
        let p = model.probability(&batch);
        Some(p)
    }

    fn reset(&mut self) {
        self.last_va = None;
        self.last_hit = None;
        self.deltas.clear();
    }
}

macro_rules! rnn_tier {
    ($ty:ident, $name:literal, $low:expr, $high:expr) => {
        pub struct $ty {
            windows: HashMap<u32, Window>,
        }

        impl Default for $ty {
            fn default() -> Self {
                Self {
                    windows: HashMap::new(),
                }
            }
        }

        impl Check for $ty {
            fn name(&self) -> &'static str {
                $name
            }

            fn observe(
                &mut self,
                ev: &Ev<'_>,
                _slot: &mut SlotState,
                _world: &World,
                _dbg: &mut crate::debug::DebugBook,
            ) -> Option<String> {
                if ev.etype == EV_PLAYER_HIT {
                    self.windows.entry(ev.slot).or_default().on_hit(ev.now);
                    return None;
                }
                if ev.etype != EV_USERCMD {
                    return None;
                }
                let probability = self.windows.entry(ev.slot).or_default().push(ev)?;
                if probability > $low && probability <= $high {
                    Some(format!(
                        "m1-rnn rotation probability {:.1}%",
                        probability * 100.0
                    ))
                } else {
                    None
                }
            }

            fn forget(&mut self, slot: u32) {
                self.windows.remove(&slot);
            }

            fn reset(&mut self) {
                for window in self.windows.values_mut() {
                    window.reset();
                }
            }

            fn clear(&mut self) {
                self.windows.clear();
            }
        }
    };
}

rnn_tier!(Unusual, "AIM_ML_UNUSUAL", 0.60, 0.70);
rnn_tier!(Strange, "AIM_ML_STRANGE", 0.70, 0.80);
rnn_tier!(Suspected, "AIM_ML_SUSPECTED", 0.80, 1.0);

#[cfg(test)]
mod tests {
    use super::*;

    fn ev<'a>(text: &'a str, now_ms: u64) -> Ev<'a> {
        Ev {
            etype: EV_USERCMD,
            slot: 1,
            tick: 1,
            now: Stamp::from_millis(now_ms),
            text,
        }
    }

    #[test]
    fn requires_a_confirmed_hit() {
        let mut window = Window::default();
        for i in 0..200u64 {
            let text = format!("n=1 t={} va=0,{},0 b=1", 100 + i as i32, i * 5);
            assert_eq!(window.push(&ev(&text, i * 33)), None);
        }
        assert!(window.deltas.is_empty());
    }

    #[test]
    fn scores_a_full_batch_after_a_hit() {
        let mut window = Window::default();
        let mut probability = None;
        window.on_hit(Stamp::from_millis(0));
        for i in 0..WINDOW_SIZE + 10 {
            let text = format!("n=1 t={} va=0,{},0 b=1", 100 + i as i32, i * 5);
            let p = window.push(&ev(&text, i as u64 * 16));
            if p.is_some() {
                probability = p;
            }
        }
        let p = probability.expect("150 in-combat deltas must produce a score");
        assert!(p.is_finite() && (0.0..=1.0).contains(&p), "p = {p}");
    }

    #[test]
    fn lapsed_window_drops_stale_deltas() {
        let mut window = Window::default();
        window.on_hit(Stamp::from_millis(0));
        for i in 0..100u64 {
            let text = format!("n=1 t={} va=0,{},0 b=1", 100 + i as i32, i * 5);
            window.push(&ev(&text, i * 16));
        }
        assert_eq!(window.deltas.len(), 99);
        // A command long after the hit lapses the window and clears it.
        let text = format!("n=1 t=1000 va=0,500,0 b=0");
        assert_eq!(window.push(&ev(&text, 10_000)), None);
        assert!(window.deltas.is_empty());
    }
}
