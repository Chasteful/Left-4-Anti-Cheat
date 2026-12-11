use super::*;

// ---------------------------------------------------------------------------
// AIM_SMOOTH  <- MX AimSmoothCheck
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct AimSmooth {
    st: HashMap<u32, SmoothState>,
}

#[derive(Default)]
struct SmoothState {
    gate: Gate,
    smooth_stack: Vec<f32>,
}

impl Check for AimSmooth {
    fn name(&self) -> &'static str {
        "AIM_SMOOTH"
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
        st.smooth(f.dx, f.dy, f.adx, f.ady)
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

impl SmoothState {
    /// AimSmoothCheck.
    fn smooth(&mut self, dx: f32, dy: f32, adx: f32, ady: f32) -> Option<String> {
        if ady == 0.0 {
            return None;
        }
        let mut alert = None;
        let angle = angle_in_degrees(dx, dy) % 90.0;
        if (ady > 1.5 && adx > 0.32) || adx > 1.5 {
            self.smooth_stack.push(angle);
        }
        if self.smooth_stack.len() >= 20 {
            let jiff = jiff_delta(&self.smooth_stack, 1);
            let mut prev = 999.0f32;
            let mut pre_prev = 999.0f32;
            for &f in &jiff {
                if f == 0.0 && prev == 0.0 && pre_prev == 0.0 {
                    if alert.is_none() {
                        alert = Some("Invalid smoothing".to_string());
                    }
                    break;
                }
                pre_prev = prev;
                prev = f;
            }
            self.smooth_stack.clear();
        }
        alert
    }
}
