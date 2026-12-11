use super::*;

// ---------------------------------------------------------------------------
// AIM_COMPLEX  <- MX AimComplexCheck
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct AimComplex {
    st: HashMap<u32, ComplexState>,
}

#[derive(Default)]
struct ComplexState {
    gate: Gate,
    comp_x: Vec<f32>,
    comp_y: Vec<f32>,
    /// Frames in the current batch whose yaw delta was exactly 0 (no mouse
    /// movement). Only used by the distinct rule.
    comp_idle_x: usize,
    comp_gcd: Vec<(i32, i32)>,
    comp_old_shannon: Option<(f32, f32)>,
    comp_perfect: f32,
    comp_similar: f32,
    comp_distinct: f32,
    comp_kireiko: f32,
    comp_randomizer: f32,
    kireiko_generic: Vec<(f32, f32)>,
}

impl Check for AimComplex {
    fn name(&self) -> &'static str {
        "AIM_COMPLEX"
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
        let st = self.st.entry(ev.slot).or_default();
        let f = st.gate.frame(ev)?;
        st.complex(f.dx, f.dy)
    }

    fn forget(&mut self, slot: u32) {
        self.st.remove(&slot);
    }

    fn reset(&mut self) {
        for st in self.st.values_mut() {
            st.gate.reset();
        }
    }

    fn clear(&mut self) {
        self.st.clear();
    }
}

impl ComplexState {
    /// AimComplexCheck.checkRaw + checkSpikes.
    fn complex(&mut self, dx: f32, dy: f32) -> Option<String> {
        let gcd_value = get_gcd_value(0.5) * 3.0; // = 0.45
        self.comp_x.push(dx);
        self.comp_y.push(dy);
        if dx == 0.0 {
            self.comp_idle_x += 1;
        }
        self.comp_gcd
            .push(((dx / gcd_value) as i32, (dy / gcd_value) as i32));
        let mut alert = None;

        // checkSpikes
        if self.comp_gcd.len() >= 10 {
            let gcds = std::mem::take(&mut self.comp_gcd);
            let gcd_yaw: Vec<f32> = gcds.iter().map(|&(a, _)| a as f32).collect();
            let gcd_pitch: Vec<f32> = gcds.iter().map(|&(_, b)| b as f32).collect();

            let vec = (kireiko_generic(&gcd_yaw), kireiko_generic(&gcd_pitch));
            self.kireiko_generic.push(vec);
            if self.kireiko_generic.len() >= 7 {
                let x: Vec<f32> = self.kireiko_generic.iter().map(|&(a, _)| a).collect();
                let x_dev = stddev(&x);
                let x_spike_max = max(&x);
                if x_dev > 5.0 && x_dev < 22.0 && x_spike_max < 50.0 {
                    bump(
                        &mut self.comp_kireiko,
                        if avg(&x) < 6.0 {
                            0.0
                        } else if x_dev < 10.0 {
                            1.5
                        } else {
                            1.0
                        },
                    );
                    if self.comp_kireiko >= 7.0 {
                        self.comp_kireiko = 6.0; // punish commented out in MX
                    }
                } else {
                    bump(
                        &mut self.comp_kireiko,
                        if x_dev < 40.0 || x_spike_max < 70.0 {
                            -0.4
                        } else {
                            -0.8
                        },
                    );
                }
                self.kireiko_generic.clear();
            }

            // randomizer flaw
            let dev_x = variance(&gcd_yaw);
            let dev_y = variance(&gcd_pitch);
            let mn = dev_x.min(dev_y);
            let mx = dev_x.max(dev_y);
            if mn < 0.09 && mx > 35.0 && min(&gcd_pitch) != 0.0 {
                bump(&mut self.comp_randomizer, 1.0);
                if self.comp_randomizer > 2.5 {
                    if alert.is_none() {
                        alert = Some("[Analysis] Randomizer flaw".to_string());
                    }
                    self.comp_randomizer = 1.5;
                }
            } else {
                bump(&mut self.comp_randomizer, -0.4);
            }
        }

        // checkRaw
        if self.comp_x.len() >= 10 {
            let x = std::mem::take(&mut self.comp_x);
            let y = std::mem::take(&mut self.comp_y);
            let dis_x = distinct_count(&x);
            let dis_y = distinct_count(&y);
            let idle_x = std::mem::take(&mut self.comp_idle_x);
            let shannon_yaw = shannon_entropy(&x);
            let shannon_pitch = shannon_entropy(&y);
            let (old_yaw, old_pitch) = self.comp_old_shannon.unwrap_or((0.0, 0.0));

            // MX treats "yaw entropy == pitch entropy" and "same entropy as the
            // previous batch" as evidence that the same randomizer drives both
            // axes. Both ties come for free on a degenerate batch: when every
            // delta is distinct on both axes both entropies are exactly
            // log2(10), and a held aim (every delta 0) gives 0 for both. With
            // L4D2's continuous float viewangles such batches are the norm, not
            // suspicious, so they neither feed nor retain the counters - a
            // degenerate batch is "no evidence", not a match.
            let degenerate = (dis_x == x.len() && dis_y == y.len()) || (dis_x == 1 && dis_y == 1);
            if degenerate {
                self.comp_perfect = 0.0;
                self.comp_similar = 0.0;
            } else {
                // perfect entropy
                if get_difference(shannon_yaw, old_yaw) < 1e-5
                    && get_difference(shannon_pitch, old_pitch) < 1e-5
                {
                    bump(&mut self.comp_perfect, 1.0);
                    if self.comp_perfect > 30.0 {
                        if alert.is_none() {
                            alert = Some(format!(
                                "[Analysis] Perfect shannon entropy {:.5}",
                                shannon_yaw
                            ));
                        }
                        self.comp_perfect = 29.0;
                    }
                } else {
                    self.comp_perfect = 0.0;
                }

                // similar entropy
                if get_difference(shannon_yaw, shannon_pitch) < 1e-5 {
                    bump(&mut self.comp_similar, 1.0);
                    if self.comp_similar > 30.0 {
                        if alert.is_none() {
                            alert = Some(format!(
                                "[Analysis] Similar shannon entropy {:.5}",
                                shannon_yaw
                            ));
                        }
                        self.comp_similar = 29.0;
                    }
                } else {
                    self.comp_similar = 0.0;
                }
            }

            // distinct
            //
            // A batch is only evidence of a small repeated step set when the
            // view was actually moving. At high sensitivity the viewangle is
            // constant between mouse ticks, so a legitimate batch can be
            // "idle, idle, idle, idle, flick" with five or six distinct yaw
            // deltas; more than two idle frames means the distinct count
            // cannot tell a tiny step set apart from a hand waiting for the
            // next tick, so such a batch carries no evidence either way.
            if idle_x <= 2 && dis_x < 8 && avg(&x).abs() > 2.5 {
                bump(&mut self.comp_distinct, 1.7);
                if self.comp_distinct >= 4.0 {
                    if alert.is_none() {
                        alert = Some("[Flaw] Invalid distinct".to_string());
                    }
                    bump(&mut self.comp_distinct, -0.5);
                }
            } else {
                bump(&mut self.comp_distinct, -0.35);
            }

            self.comp_old_shannon = Some((shannon_yaw, shannon_pitch));
        }

        alert
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed one 10-sample batch through `AimComplexCheck`, returning every
    /// alert it raised (a single call may raise one; a batch can raise more).
    fn complex_batch(st: &mut ComplexState, xs: &[f32], ys: &[f32]) -> Vec<String> {
        let mut out = Vec::new();
        for (&x, &y) in xs.iter().zip(ys) {
            if let Some(alert) = st.complex(x, y) {
                out.push(alert);
            }
        }
        out
    }

    #[test]
    fn complex_ignores_degenerate_entropy_ties() {
        // Every delta distinct on both axes => both entropies are exactly
        // log2(10) on every batch, so MX's perfect/similar tests would fire for
        // any continuous input. That is not evidence; it must not alert and must
        // not accumulate (40 batches would cross MX's >30 threshold).
        let mut st = ComplexState::default();
        let mut alerts = Vec::new();
        for b in 0..40 {
            let mut xs = Vec::new();
            let mut ys = Vec::new();
            for i in 0..10 {
                let k = 1 + b * 10 + i;
                xs.push(0.0001 * k as f32);
                ys.push(0.0002 * k as f32);
            }
            alerts.extend(complex_batch(&mut st, &xs, &ys));
        }
        assert!(
            alerts.iter().all(|a| !a.contains("shannon")),
            "degenerate entropy ties must not alert: {alerts:?}"
        );
    }

    #[test]
    fn complex_ignores_held_aim_entropy_ties() {
        // A held aim (no mouse input while firing) gives 0 entropy on both
        // axes - another free tie that must not accumulate into an alert.
        let mut st = ComplexState::default();
        let mut alerts = Vec::new();
        for _ in 0..40 {
            alerts.extend(complex_batch(&mut st, &[0.0; 10], &[0.0; 10]));
        }
        assert!(
            alerts.iter().all(|a| !a.contains("shannon")),
            "held-aim entropy ties must not alert: {alerts:?}"
        );
    }

    #[test]
    fn complex_still_flags_informative_entropy_ties() {
        // Same non-degenerate multiset on both axes (one duplicated value out of
        // ten): a real "shared randomizer" tie, which MX is meant to catch.
        let mut st = ComplexState::default();
        let batch = [0.01, 0.02, 0.03, 0.04, 0.05, 0.06, 0.07, 0.08, 0.08, 0.09];
        let mut fired = false;
        for _ in 0..40 {
            for alert in complex_batch(&mut st, &batch, &batch) {
                assert!(alert.contains("shannon"), "unexpected alert: {alert}");
                fired = true;
            }
        }
        assert!(fired, "an informative entropy tie must still be reported");
    }

    #[test]
    fn complex_distinct_ignores_idle_padded_flicks() {
        // Real batch from a legitimate high-sensitivity capture: the mouse was
        // still for five ticks (viewangle exactly constant, delta 0.0) and then
        // one tick of a fast sweep, exactly like MX's own zero deltas. Five
        // distinct deltas is not a repeated step set - it is a hand waiting.
        let xs = [0.0, 0.0, 0.0, 0.0, 0.0, 0.066, 2.222, 8.844, 14.234, 25.168];
        let ys = [
            0.0, 0.0, 0.0, 0.0, 0.0, 0.022, -0.242, -0.572, -1.408, -5.104,
        ];
        let mut st = ComplexState::default();
        let mut alerts = Vec::new();
        for _ in 0..4 {
            alerts.extend(complex_batch(&mut st, &xs, &ys));
        }
        assert!(
            alerts.iter().all(|a| !a.contains("distinct")),
            "idle-padded flicks must not look like a randomizer: {alerts:?}"
        );
    }

    #[test]
    fn complex_distinct_still_flags_active_repeated_steps() {
        // Ten frames of real movement whose yaw deltas only take three values:
        // the batch the distinct rule is actually meant to catch.
        let xs = [3.0, 3.5, 4.0, 3.0, 3.5, 4.0, 3.0, 3.5, 4.0, 3.5];
        let ys = [0.0; 10];
        let mut st = ComplexState::default();
        let mut fired = false;
        for _ in 0..4 {
            for alert in complex_batch(&mut st, &xs, &ys) {
                if alert.contains("distinct") {
                    fired = true;
                }
            }
        }
        assert!(fired, "repeated active steps must still be reported");
    }
}
