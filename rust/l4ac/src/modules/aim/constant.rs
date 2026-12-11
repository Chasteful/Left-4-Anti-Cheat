use super::*;

// ---------------------------------------------------------------------------
// AIM_CONSTANT  <- MX AimConstantCheck
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct AimConstant {
    st: HashMap<u32, ConstantState>,
}

#[derive(Default)]
struct ConstantState {
    gate: Gate,
    const_last_abs: Option<(f32, f32)>,
    const_buf1: f32,
    const_buf2: f32,
    const_buf3: f32,
}

impl Check for AimConstant {
    fn name(&self) -> &'static str {
        "AIM_CONSTANT"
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
        st.constant(f.adx, f.ady)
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

impl ConstantState {
    /// AimConstantCheck (3 constant-rotation variants). Uses abs-deltas.
    fn constant(&mut self, adx: f32, ady: f32) -> Option<String> {
        // MX guard: `getAbsDelta().getY() == 0 && getAbsDelta().getY() == 0`.
        if ady == 0.0 {
            return None;
        }
        let mut alert = None;
        let delta_yaw = adx;
        let delta_pitch = ady;
        let (last_yaw, last_pitch) = self.const_last_abs.unwrap_or((0.0, 0.0));

        let divisor_yaw = gcd_long(
            (delta_yaw as f64 * EXPANDER) as i64,
            (last_yaw as f64 * EXPANDER) as i64,
        );
        let divisor_pitch = gcd_long(
            (delta_pitch as f64 * EXPANDER) as i64,
            (last_pitch as f64 * EXPANDER) as i64,
        );
        let constant_yaw = divisor_yaw as f64 / EXPANDER;
        let constant_pitch = divisor_pitch as f64 / EXPANDER;

        // type 1
        let expanded_pitch = (delta_pitch as f64 * EXPANDER) as i64;
        let expanded_last_pitch = (last_pitch as f64 * EXPANDER) as i64;
        let gcd1 = gcd_long(expanded_pitch, expanded_last_pitch);
        let valid_angles = delta_yaw > 0.25
            && delta_pitch > 0.25
            && delta_pitch < MAX_DELTA
            && delta_yaw < MAX_DELTA;
        if gcd1 < 131_072 && valid_angles {
            self.const_buf1 = (self.const_buf1 + 1.0).min(200.0);
            if self.const_buf1 > 10.0 {
                if alert.is_none() {
                    alert = Some("Constant rotations (1)".to_string());
                }
                self.const_buf1 = 4.0;
            }
        } else if self.const_buf1 > 0.0 {
            self.const_buf1 -= 2.0;
        }

        let valid_delta = delta_yaw > MIN_DELTA
            && delta_pitch > MIN_DELTA
            && delta_yaw < MAX_DELTA
            && delta_pitch < MAX_DELTA;
        if valid_delta {
            let current_x = delta_yaw as f64 / constant_yaw;
            let current_y = delta_pitch as f64 / constant_pitch;
            let previous_x = last_yaw as f64 / constant_yaw;
            let previous_y = last_pitch as f64 / constant_pitch;
            let modulo_x = current_x % previous_x;
            let modulo_y = current_y % previous_y;
            let floor_modulo_x = (modulo_x.floor() - modulo_x).abs();
            let floor_modulo_y = (modulo_y.floor() - modulo_y).abs();
            let invalid_x = modulo_x > 60.0 && floor_modulo_x > 0.1;
            let invalid_y = modulo_y > 60.0 && floor_modulo_y > 0.1;

            // type 2
            if invalid_x && invalid_y {
                self.const_buf2 = (self.const_buf2 + 1.0).min(200.0);
                if self.const_buf2 > 6.0 {
                    if alert.is_none() {
                        alert = Some("Constant rotations (2)".to_string());
                    }
                    self.const_buf2 = 4.0;
                }
            } else if self.const_buf2 > 0.0 {
                self.const_buf2 -= 2.0;
            }

            // type 3
            if invalid_x && invalid_y {
                self.const_buf3 = (self.const_buf3
                    + if delta_pitch < 1.0 || delta_pitch > 13.0 {
                        2.0
                    } else {
                        1.0
                    })
                .max(0.0);
                if self.const_buf3 > 7.0 {
                    if alert.is_none() {
                        alert = Some("Constant rotations (3)".to_string());
                    }
                    self.const_buf3 = 0.0;
                }
            } else if self.const_buf3 > 0.0 {
                self.const_buf3 -= 2.0;
            }
        }

        self.const_last_abs = Some((delta_yaw, delta_pitch));
        alert
    }
}
