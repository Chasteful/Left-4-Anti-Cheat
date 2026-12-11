use super::*;

// ---------------------------------------------------------------------------
// AIM_FACTOR  <- MX AimFactorCheck
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct AimFactor {
    st: HashMap<u32, FactorState>,
}

#[derive(Default)]
struct FactorState {
    gate: Gate,
    factor_stack: Vec<f32>,
    factor_last_hash: f32,
    factor_last_norot: bool,
    factor_buf: f32,
    factor_ticks: u32,
}

impl Check for AimFactor {
    fn name(&self) -> &'static str {
        "AIM_FACTOR"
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
        st.factor(f.adx, f.ady)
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

impl FactorState {
    /// AimFactorCheck.
    fn factor(&mut self, adx: f32, ady: f32) -> Option<String> {
        if ady == 0.0 {
            if !self.factor_last_norot {
                push3(&mut self.factor_stack, 0.0);
            }
            let alert = self.factor_check();
            self.factor_last_norot = true;
            return alert;
        }
        push3(&mut self.factor_stack, scale_val(adx, 2));
        let alert = self.factor_check();
        self.factor_last_norot = false;
        alert
    }

    fn factor_check(&mut self) -> Option<String> {
        if self.factor_stack.len() != 3 {
            return None;
        }
        let hash = self.factor_stack[0] + self.factor_stack[1] + self.factor_stack[2];
        if hash == self.factor_last_hash {
            return None;
        }
        let centre = self.factor_stack[1];
        let mut alert = None;
        if centre > 35.0 && centre != 360.0 {
            let s0 = self.factor_stack[0];
            let s1 = self.factor_stack[1];
            let s2 = self.factor_stack[2];
            let invalid = (s0 < 1.2 && s2 < 1.2)
                || (s0 > 55.0 && s1 < 2.0 && s2 > 55.0)
                || (max(&self.factor_stack) > 70.0
                    && min(&self.factor_stack) < 1.2
                    && distinct_count(&self.factor_stack) != 3);
            if invalid {
                self.factor_buf += if centre > 160.0 {
                    3.0
                } else if centre < 60.0 {
                    1.0
                } else {
                    2.0
                };
                if self.factor_buf >= 3.0 {
                    alert = Some(format!(
                        "Factor analysis ({:.1}/{:.2})",
                        centre,
                        scale_val(s0 + s2, 2)
                    ));
                    self.factor_buf = 2.0;
                }
            }
        } else {
            self.factor_ticks += 1;
            if self.factor_ticks >= 2500 {
                self.factor_ticks = 0;
                self.factor_buf = 0.0;
            }
        }
        self.factor_last_hash = hash;
        alert
    }
}
