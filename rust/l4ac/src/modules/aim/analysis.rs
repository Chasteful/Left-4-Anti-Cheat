use super::*;

// ---------------------------------------------------------------------------
// AIM_ANALYSIS  <- MX AimAnalysisCheck
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct AimAnalysis {
    st: HashMap<u32, AnalysisState>,
}

#[derive(Default)]
struct AnalysisState {
    gate: Gate,
    ana_raw: Vec<(f32, f32)>,
    ana_limited: Vec<(f32, f32)>,
    ana_rank: f32,
    ana_longterm: Vec<f32>,
    ana_query: bool,
}

impl Check for AimAnalysis {
    fn name(&self) -> &'static str {
        "AIM_ANALYSIS"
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
        st.analysis(f.dx, f.dy)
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

impl AnalysisState {
    /// AimAnalysisCheck.checkRaw + checkLimited.
    fn analysis(&mut self, dx: f32, dy: f32) -> Option<String> {
        self.ana_raw.push((dx, dy));
        if dx.abs() > 1.35 || (dy.abs() > 1.35 && dx.abs() > 0.32) {
            self.ana_limited.push((dx, dy));
        }
        let mut alert = None;

        if self.ana_raw.len() >= 100 {
            let raw = std::mem::take(&mut self.ana_raw);
            let x: Vec<f32> = raw.iter().map(|&(a, _)| a).collect();

            let mut result_deviation: Vec<f32> = Vec::new();
            let mut result_distinct = 0i32;
            let mut yaw_stack: Vec<f32> = Vec::new();
            for &yaw in &x {
                yaw_stack.push(yaw);
                if yaw_stack.len() >= 10 {
                    result_deviation.push(stddev(&jiff_delta(&yaw_stack, 5)));
                    result_distinct += distinct_count(&jiff_delta(&yaw_stack, 4)) as i32;
                    yaw_stack.clear();
                }
            }
            let outliers5 = z_score_outliers(&result_deviation, 0.5);
            let distinct_rank = result_distinct as f32 / 60.0;

            // linear
            if outliers5.is_empty()
                || (outliers5.len() == 1 && outliers5[0].abs() > 10.0 && outliers5[0].abs() < 100.0)
            {
                if self.ana_query {
                    if alert.is_none() {
                        alert = Some(format!("[Analysis] Invalid outliers {:?}", outliers5));
                    }
                } else {
                    self.ana_query = true;
                }
            } else {
                self.ana_query = false;
            }

            // rank (sensitivity gating dropped; `xAbs == x` in MX, so the
            // upstream `getAverage(xAbs) > 1.8` is a signed average)
            if distinct_rank < 1.0 && distinct_rank > 0.7 && avg(&x) > 1.8 {
                if self.ana_rank < 0.01 {
                    if distinct_rank < 0.8 {
                        bump(&mut self.ana_rank, 0.2);
                    }
                } else {
                    bump(
                        &mut self.ana_rank,
                        if distinct_rank > 0.9 {
                            0.08
                        } else if distinct_rank > 0.8 {
                            2.0
                        } else {
                            3.0
                        },
                    );
                    if self.ana_rank >= 6.0 {
                        if alert.is_none() {
                            alert = Some(format!("[Analysis] Incorrect rank {:.2}", distinct_rank));
                        }
                        self.ana_rank = 5.0;
                    }
                }
            } else {
                bump(&mut self.ana_rank, -2.25);
            }
        }

        if self.ana_limited.len() >= 100 {
            let limited = std::mem::take(&mut self.ana_limited);
            let x: Vec<f32> = limited.iter().map(|&(a, _)| a).collect();
            let mut result_distinct = 0i32;
            let mut yaw_stack: Vec<f32> = Vec::new();
            for &yaw in &x {
                yaw_stack.push(yaw);
                if yaw_stack.len() >= 10 {
                    result_distinct += distinct_count(&jiff_delta(&yaw_stack, 4)) as i32;
                    yaw_stack.clear();
                }
            }
            let distinct_rank = result_distinct as f32 / 60.0;
            self.ana_longterm.push(distinct_rank);
            if self.ana_longterm.len() >= 10 {
                let a = avg(&self.ana_longterm);
                let normal = self.ana_longterm.iter().filter(|&&d| d > 0.97).count();
                if a < 0.95 && normal < 4 {
                    if alert.is_none() {
                        alert = Some(format!(
                            "[Analysis] Long term (avg rank {:.2}, normal {}/10)",
                            a, normal
                        ));
                    }
                }
                self.ana_longterm.clear();
            }
        }

        alert
    }
}
