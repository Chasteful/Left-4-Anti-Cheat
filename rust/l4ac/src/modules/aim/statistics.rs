use super::*;

// ---------------------------------------------------------------------------
// AIM_STATISTICS  <- MX AimStatisticsCheck
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct AimStatistics {
    st: HashMap<u32, StatisticsState>,
}

#[derive(Default)]
struct StatisticsState {
    gate: Gate,
    stat_x: Vec<f32>,
    stat_y: Vec<f32>,
    stat_shannon: Vec<f32>,
    stat_omni: f32,
    stat_zfactor: f32,
    stat_improbable: f32,
}

impl Check for AimStatistics {
    fn name(&self) -> &'static str {
        "AIM_STATISTICS"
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
        st.statistics(f.dx, f.dy)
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

impl StatisticsState {
    /// AimStatisticsCheck.checkRaw.
    fn statistics(&mut self, dx: f32, dy: f32) -> Option<String> {
        self.stat_x.push(dx);
        self.stat_y.push(dy);
        if self.stat_x.len() < 25 {
            return None;
        }
        let x = std::mem::take(&mut self.stat_x);
        let y = std::mem::take(&mut self.stat_y);
        let mut alert = None;

        let z_factor_yaw = z_score_outliers(&x, 2.0);
        let jiff_yaw = jiff_delta(&x, 5);
        let jiff_pitch = jiff_delta(&y, 5);
        let mut jiff_omni = Vec::with_capacity(jiff_yaw.len().min(jiff_pitch.len()));
        for i in 0..jiff_yaw.len().min(jiff_pitch.len()) {
            jiff_omni.push(jiff_yaw[i] / jiff_pitch[i]);
        }

        let mut total = 0.0f32;

        // omni check
        let infs = jiff_omni.iter().filter(|&&j| j.is_infinite()).count();
        let omni_iqr = iqr(&jiff_omni);
        if omni_iqr > 12.5 && omni_iqr < 96.0 && infs > 0 {
            bump(&mut self.stat_omni, if omni_iqr > 20.0 { 1.4 } else { 0.8 });
            // Sustained omni evidence is the third independent statistic; it has
            // to be able to contribute to `total` or IMPROBABLE below can never
            // be reached (KS and zFactor alone can only make `total` 2).
            if self.stat_omni > 7.0 {
                total += 1.0;
            }
            if self.stat_omni > 11.0 {
                if alert.is_none() {
                    alert = Some(format!("[Statistics] IQR {:.1} (infs={})", omni_iqr, infs));
                }
                self.stat_omni = 9.0;
            }
        } else if omni_iqr < 13.0 || infs == 0 {
            let decay = if omni_iqr < 7.0 { -5.0 } else { -3.5 };
            bump(&mut self.stat_omni, decay * BATCH_DECAY);
        }

        // Kolmogorov-Smirnov against the identity CDF
        let k_test = kolmogorov_smirnov_identity(&jiff_delta(&x, 6));
        if k_test > 10.0 && avg(&x).abs() < 13.0 {
            total += 1.0;
        }

        // Shannon entropy distinct spread (punish commented out in MX)
        self.stat_shannon.push(shannon_entropy(&jiff_yaw));
        if self.stat_shannon.len() > 9 {
            let uniq = distinct_count(&self.stat_shannon);
            let diff = get_difference(min(&self.stat_shannon), max(&self.stat_shannon));
            if uniq <= 5 && uniq > 3 && diff < 0.38 {
                // this.profile.punish(...) commented out upstream
            }
            self.stat_shannon.clear();
        }

        // jiff-delta repeated values written in scientific notation
        let mut jiff_patterns = 0i32;
        for (i, &f) in jiff_yaw.iter().enumerate() {
            if !java_scientific(f) || f == 0.0 {
                continue;
            }
            for (r, &g) in jiff_yaw.iter().enumerate() {
                if r != i && f == g {
                    jiff_patterns += 1;
                }
            }
        }
        if jiff_patterns > 2
            && avg(&x) > 3.0
            && jiff_patterns != 6
            && jiff_patterns != 12
            && jiff_patterns != 4
        {
            if alert.is_none() {
                alert = Some(format!("[Statistics] AimBot pattern {}", jiff_patterns));
            }
        }

        // zFactor
        let mut positive = false;
        let mut negative = false;
        for &d in &z_factor_yaw {
            positive |= d > 10.0;
            negative |= d < -10.0;
        }
        if z_factor_yaw.len() == 2 && positive && negative && max(&z_factor_yaw) < 55.0 {
            bump(&mut self.stat_zfactor, 1.5);
            if self.stat_zfactor > 4.0 {
                total += 1.0;
            }
            if self.stat_zfactor > 7.0 {
                if alert.is_none() {
                    alert = Some(format!(
                        "[Statistics] Suspicious zFactor {:?}",
                        z_factor_yaw
                    ));
                }
                self.stat_zfactor = 6.0;
            }
        } else {
            bump(&mut self.stat_zfactor, -1.2 * BATCH_DECAY);
        }

        // total: several independent statistics agreeing inside one 25-command
        // batch. `total` can now reach 3 (KS + zFactor + sustained omni), so the
        // old `total > 2.0` guard was simply unreachable and the counter below
        // could only ever decay - see `Improbable` in the module header.
        if let Some(detail) = self.improbable(total) {
            if alert.is_none() {
                alert = Some(detail);
            }
        }

        alert
    }

    /// Multi-statistic agreement accumulator: one batch where all three signals
    /// agree (KS + zFactor + sustained omni) pays 5, any other batch takes 2
    /// back, and three agreeing batches in a row cross 15 and report. Two
    /// signals are ordinary for a competent aim bot, so they never count. The
    /// counter restarts at 1 so a cheater who keeps going is reported again
    /// every three batches instead of once per session.
    fn improbable(&mut self, total: f32) -> Option<String> {
        if total <= 2.0 {
            bump(&mut self.stat_improbable, -2.0 * BATCH_DECAY);
            return None;
        }
        bump(&mut self.stat_improbable, 5.0);
        if self.stat_improbable < 15.0 {
            return None;
        }
        let detail = format!("[Statistics] Improbable {:.0}", self.stat_improbable);
        self.stat_improbable = 1.0;
        Some(detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn improbable_reports_after_three_agreeing_batches() {
        // One batch agreeing on two statistics is ordinary for a good aim bot;
        // three in a row is the signal MX meant to accumulate. The old `total >
        // 2.0` guard made this counter decay-only, so this test is what keeps
        // the branch alive.
        let mut st = StatisticsState::default();
        assert_eq!(st.improbable(3.0), None, "one batch is not enough");
        assert_eq!(st.improbable(3.0), None);
        let detail = st
            .improbable(3.0)
            .expect("three agreeing batches must report");
        assert!(detail.contains("Improbable"), "{detail}");
        assert_eq!(
            st.improbable(0.0),
            None,
            "the reset counter must not latch the alarm"
        );
        assert!(st.stat_improbable < 1.0);
    }

    #[test]
    fn a_single_statistic_never_accumulates_improbable() {
        // Two agreeing statistics is a normal aim bot, not an improbable one:
        // the counter must stay at zero no matter how long it goes on.
        let mut st = StatisticsState::default();
        for _ in 0..50 {
            assert_eq!(st.improbable(2.0), None, "two statistics is not improbable");
        }
        assert_eq!(st.stat_improbable, 0.0);
    }
}
