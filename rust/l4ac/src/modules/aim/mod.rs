//! Aim-assist detection: a port of MX (Minecraft anti-cheat)'s aim battery.
//!
//! MX (references/MX-Project-master, Unlicense) scores each tick's rotation
//! delta with a battery of statistical / heuristic checks. This module ports the
//! portable subset of that battery onto L4D2 usercmds, gated to the same
//! "in combat" window MX uses: only rotation deltas produced within 3.5 s of the
//! last IN_ATTACK rising edge are buffered and scored.
//!
//! Layout, one file per rule; this file holds the shared math and the gate:
//!
//!   statistics.rs   AIM_STATISTICS  <- MX AimStatisticsCheck
//!   complex.rs      AIM_COMPLEX     <- MX AimComplexCheck
//!   analysis.rs     AIM_ANALYSIS    <- MX AimAnalysisCheck
//!   constant.rs     AIM_CONSTANT    <- MX AimConstantCheck
//!   invalid.rs      AIM_INVALID     <- MX AimInvalidCheck
//!   smooth.rs       AIM_SMOOTH      <- MX AimSmoothCheck
//!   factor.rs       AIM_FACTOR      <- MX AimFactorCheck
//!   basic.rs        AIM_BASIC       <- MX AimBasicCheck
//!
//! Every sub-check keeps its own per-slot state (a shared `Gate` that tracks the
//! combat window and baseline viewangle, plus its own buffers), so unlike MX's
//! single-tick `punish()` a command may raise several independent alerts, one
//! per firing module: each alert is attributed to the exact rule that raised it.

// Mapping (MX Vec2f x = yaw, y = pitch -> L4D2 usercmd viewangles):
//   signed yaw delta   dx = wrap_deg(va[1] - prev_va[1])
//   signed pitch delta dy = va[0] - prev_va[0]
//   abs-delta yaw/pitch  = | |va[i]| - |prev_va[i]| |   (MX getAbsDelta())
//
// Deliberate divergences from MX (documented inline):
//   * Minecraft's `profile.calculateSensitivity()` gating has no L4D2
//     equivalent; it is dropped (treated as "always valid").
//   * The ML / RNN rotation check from MX is ported separately in
//     `modules/aim/ml/rnn.rs` (`AIM_ML_*`); it needs the 150-delta window and the
//     embedded model, not the per-delta statistics here.
//   * `getOutliers` in MX never sorts before computing the IQR medians; it is
//     effectively dead code in the checks ported here, so it is omitted.
//   * MX's entropy ties in AIM_COMPLEX are only accepted when the batch is not
//     degenerate (all deltas distinct, or a held aim): with continuous float
//     angles those batches tie for free. See `ComplexState::complex`.
//   * AIM_COMPLEX's distinct rule only scores a batch when the view was
//     actually moving: a fast hand at high sensitivity produces runs of
//     identical viewangles between mouse ticks, which collapses the distinct
//     count of legitimate play. See the `idle_x` guard in
//     `ComplexState::complex`.
//   * Any exact-value test here (AIM_BASIC's `pitch % 0.01`) presumes the
//     collector emits the engine's real f32 viewangles, not a rounded form.
//   * Those value-grid tests (AIM_BASIC's `% 0.01`, AIM_COMPLEX's GCD
//     randomizer flaw, AIM_SMOOTH's three identical `angle % 90` samples) are
//     inert on a high-precision collector: they fire on a rounding formatter,
//     not on a player. They are kept as canaries and the tests below pin that
//     behaviour rather than pretending they detect anything.
//   * `[Statistics] Improbable` used to be unreachable: MX's `total > 2.0` can
//     never hold when only KS and zFactor contribute (max 2), so the counter was
//     decay-only. Sustained omni evidence now adds the third point, and the
//     rule reports after three agreeing batches. See `improbable`.

use std::collections::HashMap;

use super::parse::{parse_usercmd, wrap_deg, IN_ATTACK};
use super::{Check, Ev, World};
use crate::clock::Stamp;
use crate::detector::{SlotState, EV_USERCMD};

mod aimbot;

pub mod analysis;
pub mod basic;
pub mod complex;
pub mod constant;
pub mod factor;
pub mod invalid;
pub mod ml;
pub mod smooth;
pub mod statistics;

pub use aimbot::Aimbot;
pub use analysis::AimAnalysis;
pub use basic::AimBasic;
pub use complex::AimComplex;
pub use constant::AimConstant;
pub use factor::AimFactor;
pub use invalid::AimInvalid;
pub use smooth::AimSmooth;
pub use statistics::AimStatistics;

/// 2^24, MX `Statistics.EXPANDER`.
const EXPANDER: f64 = 16_777_216.0;
/// Rotation deltas are only scored this long after the last attack (ms).
const COMBAT_WINDOW_MS: u64 = 3_500;
const MAX_DELTA: f32 = 20.0;
const MIN_DELTA: f32 = 0.1;
const INVALID_PITCH: f32 = 90.0 + 1e-6;
/// MX runs at 20 tps; this detector sees the live 30 cmd/s, so one 25-command
/// batch covers 0.83 s here but 1.25 s in MX. Every *negative* bump is scaled by
/// this factor (only the negative ones: the positive bumps, the thresholds and
/// the window sizes are left alone, so a batch still describes the same 25
/// commands and a counter now remembers the same wall-clock window instead of
/// 1.5x too short a one).
const BATCH_DECAY: f32 = 20.0 / 30.0;
// ---------------------------------------------------------------------------
// Math helpers (ported from MX `Statistics`, `Simplification`, `Euler`).
// ---------------------------------------------------------------------------

fn avg(xs: &[f32]) -> f32 {
    if xs.is_empty() {
        return 0.0;
    }
    xs.iter().sum::<f32>() / xs.len() as f32
}

/// Population variance (MX `getVariance`).
fn variance(xs: &[f32]) -> f32 {
    if xs.is_empty() {
        return 0.0;
    }
    let a = avg(xs);
    xs.iter().map(|&x| (x - a) * (x - a)).sum::<f32>() / xs.len() as f32
}

fn stddev(xs: &[f32]) -> f32 {
    variance(xs).sqrt()
}

fn min(xs: &[f32]) -> f32 {
    xs.iter().copied().fold(f32::INFINITY, f32::min)
}

fn max(xs: &[f32]) -> f32 {
    xs.iter().copied().fold(f32::NEG_INFINITY, f32::max)
}

/// Number of distinct values, compared by exact bit pattern (MX `getDistinct`
/// uses `Double.equals` on boxed values).
fn distinct_count(xs: &[f32]) -> usize {
    let mut bits: Vec<u32> = xs.iter().map(|x| x.to_bits()).collect();
    bits.sort_unstable();
    bits.dedup();
    bits.len()
}

/// Shannon entropy in bits (MX `getShannonEntropy`).
fn shannon_entropy(xs: &[f32]) -> f32 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut bits: Vec<u32> = xs.iter().map(|x| x.to_bits()).collect();
    bits.sort_unstable();
    let total = xs.len() as f32;
    let mut e = 0.0f32;
    let mut i = 0;
    while i < bits.len() {
        let mut j = i + 1;
        while j < bits.len() && bits[j] == bits[i] {
            j += 1;
        }
        let p = (j - i) as f32 / total;
        e -= p * p.log2();
        i = j;
    }
    e
}

/// MX `getJiffDelta`: `depth` passes of `| |a| - |b| |` over consecutive pairs.
fn jiff_delta(xs: &[f32], depth: usize) -> Vec<f32> {
    let mut cur: Vec<f32> = xs.to_vec();
    for _ in 0..depth {
        if cur.len() < 2 {
            break;
        }
        let mut next = Vec::with_capacity(cur.len() - 1);
        for w in cur.windows(2) {
            next.push((w[1].abs() - w[0].abs()).abs());
        }
        cur = next;
    }
    cur
}

fn percentile(xs: &[f32], p: f32) -> f32 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut s = xs.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let mut idx = ((p / 100.0 * s.len() as f32).ceil() as i64) - 1;
    if idx < 0 {
        idx = 0;
    }
    if idx >= s.len() as i64 {
        idx = s.len() as i64 - 1;
    }
    s[idx as usize]
}

fn iqr(xs: &[f32]) -> f32 {
    percentile(xs, 75.0) - percentile(xs, 25.0)
}

/// MX `getZScoreOutliers`: returns the values whose z-score magnitude exceeds
/// `threshold` (not the z-scores themselves).
fn z_score_outliers(xs: &[f32], threshold: f32) -> Vec<f32> {
    let mean = avg(xs);
    let sd = stddev(xs);
    xs.iter()
        .copied()
        .filter(|&v| ((v - mean) / sd).abs() > threshold)
        .collect()
}

/// MX `kolmogorovSmirnovTest` with the identity CDF.
fn kolmogorov_smirnov_identity(xs: &[f32]) -> f32 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut s = xs.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len() as f32;
    let mut d = 0.0f32;
    for (i, &v) in s.iter().enumerate() {
        d = d.max(((i + 1) as f32 / n - v).abs());
    }
    d
}

/// MX `getKurtosis`, including its `variance / sum` denominator quirk.
fn kurtosis(xs: &[f32]) -> f32 {
    let count = xs.len();
    if (count as f32) < 3.0 {
        return 0.0;
    }
    let sum: f32 = xs.iter().sum();
    let c = count as f32;
    let eff_first = c * (c + 1.0) / ((c - 1.0) * (c - 2.0) * (c - 3.0));
    let eff_second = 3.0 * (c - 1.0).powi(2) / ((c - 2.0) * (c - 3.0));
    let average = sum / c;
    let mut v = 0.0f32;
    let mut v2 = 0.0f32;
    for &x in xs {
        let d = average - x;
        v += d * d;
        v2 += d * d * d * d;
    }
    eff_first * (v2 / (v / sum).powi(2)) - eff_second
}

/// MX `getKireikoGeneric`.
fn kireiko_generic(xs: &[f32]) -> f32 {
    (kurtosis(xs) + variance(xs) * 3.0) / 20.0
}

/// MX `getGcd(long, long)`: returns `current` until `previous` drops below 2^14.
fn gcd_long(current: i64, previous: i64) -> i64 {
    if previous <= 16_384 {
        current
    } else {
        gcd_long(previous, current % previous)
    }
}

/// MX `getGCD(float)`.
fn get_gcd(s: f32) -> f32 {
    let f1 = s * 0.6 + 0.2;
    f1 * f1 * f1 * 8.0
}

/// MX `getGCDValue(float)`.
fn get_gcd_value(s: f32) -> f32 {
    get_gcd(s) * 0.15
}

/// True when Java's `Double.toString` would print `v` in scientific notation.
fn java_scientific(v: f32) -> bool {
    v != 0.0 && (v.abs() < 1e-3 || v.abs() >= 1e7)
}

/// MX `isExponentiallySmall`.
fn is_exponentially_small(v: f32) -> bool {
    v < 1.0 && (java_scientific(v) || v == 0.0)
}

/// MX `Simplification.scaleVal`: round up to `scale` decimal places.
fn scale_val(v: f32, scale: i32) -> f32 {
    let m = 10f32.powi(scale);
    (v * m).ceil() / m
}

/// MX `Euler.getAngleInDegrees`: `atan2(delta.x, delta.y)` in degrees, wrapped
/// to [0, 360).
fn angle_in_degrees(dx: f32, dy: f32) -> f32 {
    let mut a = dx.atan2(dy).to_degrees();
    if a < 0.0 {
        a += 360.0;
    }
    a
}

/// MX `getDifference(a, b) = | |a| - |b| |`.
fn get_difference(a: f32, b: f32) -> f32 {
    (a.abs() - b.abs()).abs()
}

/// MX `increaseBuffer`: add and clamp at zero.
fn bump(b: &mut f32, v: f32) {
    *b = (*b + v).max(0.0);
}

/// EvictingList(3): keep the last three values.
fn push3(stack: &mut Vec<f32>, v: f32) {
    if stack.len() == 3 {
        stack.remove(0);
    }
    stack.push(v);
}
// ---------------------------------------------------------------------------
// Combat gate: shared by every sub-check, tracks the attack rising edge, the
// baseline viewangle and whether the current command is inside the combat
// window. Returns the derived deltas as a `Frame` when in combat.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Gate {
    last_va: Option<[f32; 3]>,
    last_attack_btn: Option<bool>,
    last_attack: Option<Stamp>,
}

struct Frame {
    dx: f32,
    dy: f32,
    adx: f32,
    ady: f32,
    /// current pitch `cmd.va[0]`
    pitch: f32,
    /// current yaw `cmd.va[1]`
    yaw: f32,
}

impl Gate {
    fn frame(&mut self, ev: &Ev<'_>) -> Option<Frame> {
        let cmd = parse_usercmd(ev.text)?;
        if cmd.t == i32::MIN || cmd.n == 0 {
            return None;
        }

        // Rising edge of IN_ATTACK opens the combat window.
        let attack = (cmd.b & IN_ATTACK) != 0;
        let rising = attack && self.last_attack_btn.map(|a| !a).unwrap_or(true);
        self.last_attack_btn = Some(attack);
        if rising {
            self.last_attack = Some(ev.now);
        }

        // Baseline is maintained every command, combat or not, so the first
        // combat delta is measured from the last pre-combat view angle.
        let prev = self.last_va.replace(cmd.va)?;
        let dx = wrap_deg(cmd.va[1] - prev[1]);
        let dy = cmd.va[0] - prev[0];
        let adx = (cmd.va[1].abs() - prev[1].abs()).abs();
        let ady = (cmd.va[0].abs() - prev[0].abs()).abs();

        let in_combat = self
            .last_attack
            .map(|a| ev.now.since(a) <= COMBAT_WINDOW_MS)
            .unwrap_or(false);
        if !in_combat {
            return None;
        }

        Some(Frame {
            dx,
            dy,
            adx,
            ady,
            pitch: cmd.va[0],
            yaw: cmd.va[1],
        })
    }

    /// Matches the original combined rule: only the baseline window is cleared
    /// on reset; buffers survive.
    fn reset(&mut self) {
        self.last_va = None;
        self.last_attack = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jiff_delta_takes_abs_of_abs_diff() {
        assert_eq!(jiff_delta(&[1.0, 2.0, 3.0], 1), vec![1.0, 1.0]);
        // | |2|-|1| |=1, | |3|-|2| |=1; second pass over [1,1] -> 0
        assert_eq!(jiff_delta(&[1.0, 2.0, 3.0], 2), vec![0.0]);
    }

    #[test]
    fn shannon_entropy_two_value_uniform() {
        let e = shannon_entropy(&[1.0, 1.0, 2.0, 2.0]);
        assert!((e - 1.0).abs() < 1e-6, "expected 1.0 bit, got {}", e);
    }

    #[test]
    fn gcd_long_stops_at_2p14() {
        assert_eq!(gcd_long(200_000, 150_000), 50_000);
        assert_eq!(gcd_long(48, 18), 48); // previous <= 16384 -> returns current
    }

    #[test]
    fn exponentially_small_detects_scientific() {
        assert!(is_exponentially_small(1e-30));
        assert!(is_exponentially_small(0.0));
        assert!(!is_exponentially_small(0.5));
    }

    #[test]
    fn angle_in_degrees_matches_atan2() {
        let a = angle_in_degrees(1.0, 0.0); // atan2(1, 0) = 90 deg
        assert!((a - 90.0).abs() < 1e-4, "got {}", a);
        let b = angle_in_degrees(-1.0, 0.0); // atan2(-1, 0) = -90 -> +360 = 270
        assert!((b - 270.0).abs() < 1e-4, "got {}", b);
    }

    #[test]
    fn scale_val_rounds_up() {
        assert_eq!(scale_val(1.234, 2), 1.24);
        assert_eq!(scale_val(0.001, 2), 0.01);
    }
}
