use super::*;

// ---------------------------------------------------------------------------
// AIM_INVALID  <- MX AimInvalidCheck
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct AimInvalid {
    st: HashMap<u32, InvalidState>,
}

#[derive(Default)]
struct InvalidState {
    gate: Gate,
    invalid_buf: f32,
}

impl Check for AimInvalid {
    fn name(&self) -> &'static str {
        "AIM_INVALID"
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
        st.invalid(f.adx, f.ady, f.pitch)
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

impl InvalidState {
    /// AimInvalidCheck.
    fn invalid(&mut self, adx: f32, ady: f32, pitch: f32) -> Option<String> {
        if ady == 0.0 {
            return None;
        }
        let mut alert = None;
        if is_exponentially_small(ady) && ady > 0.0 && adx > 0.5 {
            self.invalid_buf += 20.0;
            if self.invalid_buf > 70.0 {
                if alert.is_none() {
                    alert = Some(format!("Invalid Pitch {:.3}", ady));
                }
            }
        } else {
            self.invalid_buf -= 1.0;
        }
        if pitch > INVALID_PITCH {
            if alert.is_none() {
                alert = Some("Unlimited Pitch".to_string());
            }
        }
        alert
    }
}
