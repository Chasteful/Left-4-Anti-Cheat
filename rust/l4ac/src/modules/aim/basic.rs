use super::*;

// ---------------------------------------------------------------------------
// AIM_BASIC  <- MX AimBasicCheck
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct AimBasic {
    st: HashMap<u32, BasicState>,
}

#[derive(Default)]
struct BasicState {
    gate: Gate,
    basic_rotations: Vec<(f32, f32)>,
    basic_vl: f32,
    basic_vl_l2: f32,
    basic_streak: i32,
    basic_reason: String,
}

impl Check for AimBasic {
    fn name(&self) -> &'static str {
        "AIM_BASIC"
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
        st.basic(f.yaw, f.pitch, f.dx, f.dy, f.ady)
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

impl BasicState {
    /// AimBasicCheck.
    fn basic(&mut self, to_yaw: f32, to_pitch: f32, dx: f32, dy: f32, ady: f32) -> Option<String> {
        if ady == 0.0 {
            return None;
        }
        let mut alert = None;

        // randomizer flaw (immediate, upstream vl 2.5)
        if (dy > 1.5 || dx > 3.0) && (to_pitch == 0.0 || to_pitch % 0.01 == 0.0) {
            alert = Some(format!(
                "[Heuristic] Randomizer flaw (pitch={:.2})",
                to_pitch
            ));
        }

        self.basic_rotations.push((to_yaw, to_pitch));
        if self.basic_rotations.len() >= 10 {
            if let Some(d) = self.basic_check_default() {
                if alert.is_none() {
                    alert = Some(d);
                }
            }
        }
        alert
    }

    fn basic_check_default(&mut self) -> Option<String> {
        let rotations = std::mem::take(&mut self.basic_rotations);
        let mut alert = None;

        let mut yaws: Vec<f32> = Vec::new();
        let mut old_yaw = rotations[0].0;
        for &(yaw, _) in &rotations {
            yaws.push((yaw - old_yaw).abs());
            old_yaw = yaw;
        }

        let mut old_yaw_result = rotations[0].0;
        let mut old_pitch_result = rotations[0].1;
        let mut old_yaw_change = 0.0f32;
        let yaw_change_first = (rotations[0].0 - rotations[1].0).abs();

        let mut machine_known = 0i32;
        let mut constant_rot = 0i32;
        let mut gcd = 0i32;
        let mut agg_p_i = 0i32;
        let mut agg_p_d = 0i32;
        let mut agg_p_i2 = 0i32;
        let mut agg_p_d2 = 0i32;
        let mut robotized_amount = 0i32;
        let mut aggressive_aim = 0i32;
        let mut infinitives = 0i32;

        for &(yaw, pitch) in &rotations {
            let yaw_change = (yaw - old_yaw_result).abs();
            let pitch_change = (pitch - old_pitch_result).abs();
            let robotized = (yaw_change - yaw_change_first).abs();
            let diff_between = yaw_change - old_yaw_change;
            let interpolation = scale_val(yaw_change / robotized, 2);

            if robotized < 2.0 && yaw_change > 2.5 {
                robotized_amount += 1;
            }
            if robotized < 0.99 && yaw_change > 4.0 {
                machine_known += 1;
            }
            if robotized < 0.02 && yaw_change > 3.0 {
                constant_rot += 1;
            }
            if robotized < 2.0 && yaw_change > 3.0 {
                aggressive_aim += 1;
            }
            if interpolation.is_infinite() && yaw_change > 0.0 {
                infinitives += 1;
                if infinitives > 1 && yaw_change < 0.4 {
                    infinitives -= 1;
                }
            }
            if yaw_change == 0.1 || pitch_change == 0.1 {
                gcd += 1;
            }
            if yaw_change == 0.01 || pitch_change == 0.01 {
                gcd += 1;
            }
            if diff_between > 0.01 && diff_between < 2.0 {
                agg_p_i += 1;
            }
            if diff_between < -0.01 && diff_between > -2.0 {
                agg_p_d += 1;
            }
            if diff_between > 2.0 {
                agg_p_i2 += 1;
            }
            if diff_between < -2.0 {
                agg_p_d2 += 1;
            }

            old_yaw_result = yaw;
            old_pitch_result = pitch;
            old_yaw_change = yaw_change;
        }

        // sensitivity dropped: use MX's `sens > 65` branch.
        if robotized_amount > 8 {
            self.basic_vl += 125.0;
            self.basic_reason = "heuristic(sync)".to_string();
        }
        if aggressive_aim > 8 {
            self.basic_vl += 50.0;
            self.basic_reason = "heuristic(aggressive)".to_string();
        }
        if machine_known > 7 {
            self.basic_vl += 100.0;
            self.basic_reason = "heuristic(aim)".to_string();
        }
        if constant_rot > 3 {
            self.basic_vl += 65.0;
            self.basic_reason = "heuristic(constant)".to_string();
        }
        if infinitives > 1 && avg(&yaws).abs() > 3.2 {
            self.basic_vl_l2 += 55.0;
        }
        if gcd > 0 {
            self.basic_vl += 1000.0;
            self.basic_reason = "pattern(gcd)".to_string();
        }
        if agg_p_i > 3 && agg_p_d > 3 {
            self.basic_vl_l2 += 25.0;
        }
        if agg_p_i2 > 3 && agg_p_d2 > 3 && (agg_p_i2 + agg_p_d2) > 8 {
            self.basic_streak += 1;
            if self.basic_streak > 2 {
                self.basic_vl += 55.0;
                self.basic_reason = "pattern(snap)".to_string();
            }
        } else {
            self.basic_streak = 0;
        }

        if self.basic_vl > 400.0 {
            if alert.is_none() {
                alert = Some(format!("[Component] {}", self.basic_reason));
            }
            self.basic_vl = 360.0;
        }
        if self.basic_vl_l2 > 400.0 {
            if alert.is_none() {
                alert = Some("[Flaw] Interpolation".to_string());
            }
            self.basic_vl_l2 -= 65.0;
        }
        if self.basic_vl > 0.0 {
            self.basic_vl -= 5.0;
        }
        if self.basic_vl > 400.0 {
            self.basic_vl -= 10.0;
        }
        if self.basic_vl_l2 > 0.0 {
            self.basic_vl_l2 -= 5.0;
        }
        if self.basic_vl_l2 > 380.0 {
            self.basic_vl_l2 -= 10.0;
        }

        alert
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_randomizer_requires_an_exact_hundredth() {
        let mut st = BasicState::default();
        let alert = st.basic(0.0, 1.28, 0.0, 2.0, 2.0);
        assert!(
            alert.as_deref().is_some_and(|a| a.contains("Randomizer")),
            "1.28 is exactly divisible by 0.01f32: {alert:?}"
        );
        let mut st = BasicState::default();
        let alert = st.basic(0.0, 0.05, 0.0, 2.0, 2.0);
        assert!(alert.is_none(), "0.05 must not look like a flaw: {alert:?}");
    }

    #[test]
    fn hundredth_grid_values_satisfy_the_randomizer_test() {
        // The collector used to emit `%.2f` viewangles, which put every angle on
        // this grid; these are the pitches from real false-positive reports. The
        // test pins why the wire format has to stay high precision: on the grid
        // the heuristic measures the formatter instead of the player.
        for pitch in [1.28_f32, 0.04, 0.03, 0.02, -0.08, 1.92, -0.48] {
            assert_eq!(pitch % 0.01, 0.0, "{pitch} should be on the grid");
        }
        assert_ne!(0.05_f32 % 0.01, 0.0);
    }
}
