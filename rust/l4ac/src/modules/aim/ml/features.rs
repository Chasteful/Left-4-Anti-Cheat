//! Input preprocessing for the MX `m1-rnn` rotation model.
//!
//! This is a line-by-line port of Millennium's `RawSequencePreprocessor`,
//! `StatisticalSequencePreprocessor` and the model's built-in hybrid selector,
//! together with the `Statistics` / `MathML` helpers they use.
//!
//! The Java implementation is deliberately reproduced including its quirks:
//! the outlier/IQR medians are taken from *unsorted* slices, the jiff deltas are
//! computed in `f32`, the Shannon-entropy identity hashes the `Double` bits, and
//! NaN/Inf statistics are folded to 0 by the `safe()` wrapper before scaling.
//! Deviating from those details changes the model input and therefore the score.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// A prepared model input: `len` time steps of `width` features plus a mask.
#[derive(Debug, Clone)]
pub struct Batch {
    pub len: usize,
    pub width: usize,
    /// Row-major `len x width` features.
    pub data: Vec<f64>,
    /// Per-step attention mask (1.0 = real step, 0.0 = padding).
    pub mask: Vec<f64>,
}

/// Learned per-axis embeddings used by the raw/hybrid preprocessor.
#[derive(Debug, Clone)]
pub struct Embeddings {
    pub wy: Vec<f64>,
    pub wp: Vec<f64>,
    pub b: Vec<f64>,
}

/// Raw deltas -> embedded sequence (port of `RawSequencePreprocessor`).
///
/// `x[t][i] = tanh(yaw/100) * embeddingWy[i] + tanh(pitch/100) * embeddingWp[i] + embeddingB[i]`
pub fn raw(deltas: &[(f64, f64)], emb: &Embeddings) -> Batch {
    let t = deltas.len();
    let width = emb.wy.len();
    let mut data = vec![0.0; t * width];
    for (ti, &(yaw, pitch)) in deltas.iter().enumerate() {
        let vy = (yaw / 100.0).tanh();
        let vp = (pitch / 100.0).tanh();
        for (i, slot) in data[ti * width..(ti + 1) * width].iter_mut().enumerate() {
            *slot = vy * emb.wy[i] + vp * emb.wp[i] + emb.b[i];
        }
    }
    Batch {
        len: t,
        width,
        data,
        mask: vec![1.0; t],
    }
}

/// Statistical feature preprocessor (port of `StatisticalSequencePreprocessor`).
///
/// The delta stream is split into at most 15 windows of at least 15 samples;
/// each window becomes one row of 11 statistics plus 4 "smoothness" counters,
/// scaled into (-1, 1). Windows with fewer than 3 samples are skipped.
pub fn statistical(deltas: &[(f64, f64)], input_size: usize) -> Batch {
    let total = deltas.len();
    let target_window_size = 20usize;
    let mut num_windows = (total / target_window_size).max(2);
    num_windows = num_windows.min(15);
    let window_size = (total / num_windows).max(15);

    let mut rows: Vec<Vec<f64>> = Vec::with_capacity(num_windows);
    for w in 0..num_windows {
        let start = w * window_size;
        if start >= total {
            break;
        }
        let end = if w == num_windows - 1 {
            total
        } else {
            (start + window_size).min(total)
        };
        let magnitudes: Vec<f64> = deltas[start..end]
            .iter()
            .map(|&(x, y)| x.hypot(y))
            .collect();
        if magnitudes.len() < 3 {
            continue;
        }
        rows.push(extract(&magnitudes, input_size));
    }

    let used = rows.len();
    if used < 2 {
        let target_len = used.max(2);
        let mut data = vec![0.0; target_len * input_size];
        for (r, row) in rows.iter().enumerate() {
            data[r * input_size..(r + 1) * input_size].copy_from_slice(row);
        }
        let mut mask = vec![0.0; target_len];
        for m in mask.iter_mut().take(used) {
            *m = 1.0;
        }
        Batch {
            len: target_len,
            width: input_size,
            data,
            mask,
        }
    } else {
        let mut data = vec![0.0; used * input_size];
        for (r, row) in rows.iter().enumerate() {
            data[r * input_size..(r + 1) * input_size].copy_from_slice(row);
        }
        Batch {
            len: used,
            width: input_size,
            data,
            mask: vec![1.0; used],
        }
    }
}

/// The model's own hybrid selector (`RNNModelML.HybridPre`): statistical
/// features for sequences of at least 40 deltas, raw embedding otherwise.
pub fn hybrid(deltas: &[(f64, f64)], emb: &Embeddings, input_size: usize) -> Batch {
    if deltas.len() >= 40 {
        statistical(deltas, input_size)
    } else {
        raw(deltas, emb)
    }
}

const SCALERS: [f64; 16] = [
    5.0, 0.5, 10.0, 20.0, 3.0, 10.0, 20.0, 0.5, 1.0, 15.0, 5.0, 2.0, 2.0, 2.0, 2.0, 1.0,
];

fn extract(seq: &[f64], input_size: usize) -> Vec<f64> {
    let mut f = vec![0.0; input_size];
    let statistics = [
        shannon_entropy_identity(seq),
        kolmogorov_jiff_identity(seq),
        outliers_identity(seq),
        distinct_identity(seq),
        skewness(seq),
        kurtosis(seq),
        stddev(seq),
        gini_index(seq),
        coefficient_of_variation(seq),
        iqr(seq),
        (average(seq) - mode_double(seq)).abs(),
    ];
    let stats_len = statistics.len().min(input_size);
    for (i, v) in statistics.iter().enumerate().take(stats_len) {
        f[i] = sanitize(*v);
    }

    let smooth = smooth_identity(seq);
    let mut idx = stats_len;
    for v in smooth {
        if idx < input_size {
            f[idx] = v;
            idx += 1;
        }
    }
    while idx < input_size {
        f[idx] = 0.0;
        idx += 1;
    }

    for (i, value) in f.iter_mut().enumerate() {
        let scaler = SCALERS.get(i).copied().unwrap_or(1.0);
        let n = *value / scaler;
        *value = n / (1.0 + n.abs());
    }
    f
}

fn sanitize(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------
// Statistics (port of Millennium `Statistics`)
// ---------------------------------------------------------------------------

fn average(xs: &[f64]) -> f64 {
    let sum: f64 = xs.iter().sum();
    let result = sum / xs.len() as f64;
    if result.is_nan() {
        0.0
    } else {
        result
    }
}

fn variance(xs: &[f64]) -> f64 {
    let count = xs.len() as f64;
    let sum: f64 = xs.iter().sum();
    let avg = sum / count;
    let mut v = 0.0;
    for x in xs {
        v += (x - avg).powi(2);
    }
    v / count
}

fn stddev(xs: &[f64]) -> f64 {
    variance(xs).sqrt()
}

fn skewness(xs: &[f64]) -> f64 {
    let count = xs.len();
    let sum: f64 = xs.iter().sum();
    let mut sorted = xs.to_vec();
    sorted.sort_by(f64_cmp);
    let mean = sum / count as f64;
    let median = if count % 2 != 0 {
        sorted[count / 2]
    } else {
        (sorted[(count - 1) / 2] + sorted[count / 2]) / 2.0
    };
    let var = variance(xs);
    3.0 * (mean - median) / var
}

fn kurtosis(xs: &[f64]) -> f64 {
    let count = xs.len();
    let sum: f64 = xs.iter().sum();
    if (count as f64) < 3.0 {
        return 0.0;
    }
    let c = count as f64;
    let efficiency_first = c * (c + 1.0) / ((c - 1.0) * (c - 2.0) * (c - 3.0));
    let efficiency_second = 3.0 * (c - 1.0).powi(2) / ((c - 2.0) * (c - 3.0));
    let avg = sum / c;
    let mut variance = 0.0;
    let mut variance_squared = 0.0;
    for x in xs {
        variance += (avg - x).powi(2);
        variance_squared += (avg - x).powi(4);
    }
    efficiency_first * (variance_squared / (variance / sum).powi(2)) - efficiency_second
}

fn gini_index(xs: &[f64]) -> f64 {
    let mut sorted = xs.to_vec();
    sorted.sort_by(f64_cmp);
    let n = sorted.len();
    let mut sum = 0.0;
    for a in &sorted {
        for b in &sorted {
            sum += (a - b).abs();
        }
    }
    let mean = average(xs);
    if mean == 0.0 {
        0.0
    } else {
        sum / (2 * n * n) as f64 / mean
    }
}

fn coefficient_of_variation(xs: &[f64]) -> f64 {
    let mean = average(xs);
    if mean == 0.0 {
        0.0
    } else {
        stddev(xs) / mean
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let mut index = ((p / 100.0 * sorted.len() as f64).ceil() as i64) - 1;
    if index < 0 {
        index = 0;
    }
    if index as usize >= sorted.len() {
        index = sorted.len() as i64 - 1;
    }
    sorted[index as usize]
}

fn iqr(xs: &[f64]) -> f64 {
    let mut sorted = xs.to_vec();
    sorted.sort_by(f64_cmp);
    percentile(&sorted, 75.0) - percentile(&sorted, 25.0)
}

fn mode_double(xs: &[f64]) -> f64 {
    let mut max_value = -1.0f64;
    let mut max_count = 0usize;
    for (i, &current) in xs.iter().enumerate() {
        let mut count = 1usize;
        for &other in &xs[i + 1..] {
            if (other - current).abs() < 0.001 {
                count += 1;
            }
        }
        if count > max_count {
            max_count = count;
            max_value = current;
        } else if count == max_count {
            max_value = f64::NAN;
        }
    }
    max_value
}

fn shannon_entropy(xs: &[f64]) -> f64 {
    let mut freq: HashMap<u64, u64> = HashMap::new();
    for &v in xs {
        *freq.entry(v.to_bits()).or_insert(0) += 1;
    }
    let total = xs.len() as f64;
    -freq
        .values()
        .map(|&count| {
            let p = count as f64 / total;
            p * (p.ln() / std::f64::consts::LN_2)
        })
        .sum::<f64>()
}

fn distinct(xs: &[f64]) -> usize {
    let mut set: HashSet<u64> = HashSet::new();
    for &v in xs {
        set.insert(v.to_bits());
    }
    set.len()
}

fn distinct_identity(xs: &[f64]) -> f64 {
    (distinct(xs) / 2) as f64
}

/// `MathML.shannonEntropyIdentity`: `Double.hashCode(entropy) / 10000`.
fn shannon_entropy_identity(xs: &[f64]) -> f64 {
    let entropy = shannon_entropy(xs);
    let bits = entropy.to_bits();
    // Java `Double.hashCode`: (int)(bits ^ (bits >>> 32)).
    let hash = (bits ^ (bits >> 32)) as i32;
    ((hash as i64) / 10000) as f64
}

/// `Statistics.getJiffDelta(data, 1)` with its `f32` arithmetic.
fn jiff_delta(xs: &[f64]) -> Vec<f64> {
    const MIN_VALUE: f32 = f32::from_bits(1); // Java Float.MIN_VALUE
    let mut old = MIN_VALUE;
    let mut out: Vec<f32> = Vec::with_capacity(xs.len());
    for &v in xs {
        let n = v as f32;
        if old == MIN_VALUE {
            old = n;
            continue;
        }
        out.push((n.abs() - old.abs()).abs());
        old = n;
    }
    out.into_iter().map(|v| v as f64).collect()
}

fn kolmogorov_smirnov(xs: &[f64]) -> f64 {
    let mut sorted = xs.to_vec();
    sorted.sort_by(f64_cmp);
    let n = sorted.len();
    let mut d = 0.0f64;
    for (i, &x) in sorted.iter().enumerate() {
        let empirical = (i + 1) as f64 / n as f64;
        d = d.max((empirical - x).abs());
    }
    d
}

/// `MathML.kolmogorovJiffIdentity`.
fn kolmogorov_jiff_identity(xs: &[f64]) -> f64 {
    let jiff = jiff_delta(xs);
    if jiff.is_empty() {
        return 0.0;
    }
    let d = kolmogorov_smirnov(&jiff);
    ((d / 4.0) as i32) as f64
}

/// `Statistics.getMedian` on a possibly-unsorted slice (MX quirk).
fn median_unsorted(v: &[f64]) -> f64 {
    let n = v.len();
    if n % 2 == 0 {
        (v[n / 2] + v[n / 2 - 1]) / 2.0
    } else {
        v[n / 2]
    }
}

/// `MathML.outliersIdentity` = low outliers + high outliers + duplicates.
fn outliers_identity(xs: &[f64]) -> f64 {
    let n = xs.len();
    let q1 = median_unsorted(&xs[0..n / 2]);
    let q3 = median_unsorted(&xs[n / 2..]);
    let iqr = (q1 - q3).abs();
    let low = q1 - 1.5 * iqr;
    let high = q3 + 1.5 * iqr;
    let mut outliers = 0usize;
    for &v in xs {
        if v < low {
            outliers += 1;
        } else if v > high {
            outliers += 1;
        }
    }
    let duplicates = n - distinct(xs);
    (outliers + duplicates) as f64
}

/// `MathML.smoothIdentity`: four "how machine-like is this stream" counters.
fn smooth_identity(rotations: &[f64]) -> [f64; 4] {
    if rotations.len() < 2 {
        return [0.0; 4];
    }
    let mut old = rotations[0];
    let first = (rotations[0] - rotations[1]).abs();
    let (mut robotized, mut machine, mut constant, mut aggressive) = (0i32, 0i32, 0i32, 0i32);
    for &r in rotations {
        let yaw_change = (r - old).abs();
        let robotizedness = (yaw_change - first).abs();
        if robotizedness < 2.0 && yaw_change > 2.5 {
            robotized += 1;
        }
        if robotizedness < 0.99 && yaw_change > 4.0 {
            machine += 1;
        }
        if robotizedness < 0.02 && yaw_change > 3.0 {
            constant += 1;
        }
        if robotizedness < 2.0 && yaw_change > 3.0 {
            aggressive += 1;
        }
        old = r;
    }
    [
        robotized as f64,
        machine as f64,
        constant as f64,
        aggressive as f64,
    ]
}

fn f64_cmp(a: &f64, b: &f64) -> Ordering {
    a.partial_cmp(b).unwrap_or(Ordering::Equal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statistical_window_layout_for_150() {
        let deltas: Vec<(f64, f64)> = (0..150).map(|i| (i as f64 * 0.5, 1.0)).collect();
        let batch = statistical(&deltas, 16);
        // 7 windows of 21 samples, all with >= 3 magnitudes.
        assert_eq!(batch.len, 7);
        assert_eq!(batch.width, 16);
        assert_eq!(batch.mask, vec![1.0; 7]);
        for row in batch.data.chunks(16) {
            for v in row {
                assert!(v.is_finite());
                assert!(*v > -1.0 && *v < 1.0);
            }
        }
    }

    #[test]
    fn statistical_falls_back_to_two_padded_rows() {
        let deltas: Vec<(f64, f64)> = (0..10).map(|i| (i as f64, 0.0)).collect();
        let batch = statistical(&deltas, 16);
        assert_eq!(batch.len, 2);
        assert_eq!(batch.mask, vec![1.0, 0.0]);
    }

    #[test]
    fn smooth_identity_counts_machine_like_motion() {
        // A perfectly constant 5-degree-per-step sweep: every step repeats the
        // first step's delta, so all four machine-like counters fire.
        let seq: Vec<f64> = (0..21).map(|i| i as f64 * 5.0).collect();
        let s = smooth_identity(&seq);
        assert!(s[0] > 0.0 && s[1] > 0.0 && s[2] > 0.0 && s[3] > 0.0);
    }
}
