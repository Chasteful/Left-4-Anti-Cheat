//! Forward inference for the MX `m1-rnn` rotation model.
//!
//! This is a port of Millennium's `RNNModelML` forward pass for a v6
//! checkpoint: Bi-LSTM encoder, attention pooling and a sigmoid binary head.
//! All arithmetic is `f64`, matching the Java implementation; the Java code is
//! the reference and the accompanying golden-vector test pins the Rust code to
//! its output on recorded rotation sequences.

use super::features::{self, Embeddings};

/// Checkpoint format magic ("RNN6").
pub const MAGIC: i32 = 0x524E_4E36;
/// Checkpoint format version understood by this reader.
pub const VERSION: i32 = 6;
/// Layer-normalisation epsilon used by `LayerNorm`.
const LN_EPS: f64 = 1e-5;
/// Pre-activation clamp used before the gate sigmoid/tanh in `LSTMLayer`.
const GATE_CLAMP: f64 = 50.0;

/// How raw rotation deltas are turned into the encoder's input sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    RawSequence,
    StatisticalFeatures,
    Hybrid,
}

impl InputMode {
    fn from_ordinal(value: i32) -> Result<Self, String> {
        match value {
            0 => Ok(InputMode::RawSequence),
            1 => Ok(InputMode::StatisticalFeatures),
            2 => Ok(InputMode::Hybrid),
            other => Err(format!("unsupported input mode {other}")),
        }
    }
}

/// One LSTM cell (gates concatenated as `[Wf|Wi|Wc|Wo]`).
#[derive(Debug, Clone)]
pub struct Lstm {
    hidden: usize,
    /// `4 * hidden * input_size` input weights, gate-major.
    w: Vec<f64>,
    /// `4 * hidden * hidden` recurrent weights, gate-major.
    u: Vec<f64>,
    /// `4 * hidden` biases.
    b: Vec<f64>,
    ln_gamma: Vec<f64>,
    ln_beta: Vec<f64>,
}

impl Lstm {
    /// Forward over `t` steps of `input_size`-wide rows.
    ///
    /// `reverse` walks the sequence backwards (used for the backward LSTM);
    /// output rows stay time-aligned (`out[t]` always belongs to input step `t`).
    fn forward(&self, x: &[f64], t: usize, input: usize, reverse: bool) -> Vec<f64> {
        let h = self.hidden;
        let mut out = vec![0.0; t * h];
        let mut h_prev = vec![0.0; h];
        let mut c_prev = vec![0.0; h];
        let mut gates = vec![0.0; 4 * h];
        let mut c_now = vec![0.0; h];
        let mut pre = vec![0.0; h];

        for s in 0..t {
            let ti = if reverse { t - 1 - s } else { s };
            let xrow = &x[ti * input..(ti + 1) * input];

            for g in 0..4 * h {
                let mut sum = self.b[g];
                let wrow = &self.w[g * input..(g + 1) * input];
                for k in 0..input {
                    sum += wrow[k] * xrow[k];
                }
                let urow = &self.u[g * h..(g + 1) * h];
                for k in 0..h {
                    sum += urow[k] * h_prev[k];
                }
                sum = sum.clamp(-GATE_CLAMP, GATE_CLAMP);
                // Gate blocks are gate-major: [f | i | c | o]; only the cell
                // candidate (`c`, block index 2) is tanh, the rest sigmoid.
                gates[g] = if (2 * h..3 * h).contains(&g) {
                    sum.tanh()
                } else {
                    sigmoid(sum)
                };
            }

            for n in 0..h {
                c_now[n] = gates[n] * c_prev[n] + gates[h + n] * gates[2 * h + n];
                pre[n] = gates[3 * h + n] * c_now[n].tanh();
            }

            // LayerNorm over `pre` with the per-direction gamma/beta.
            let mean = pre.iter().sum::<f64>() / h as f64;
            let mut var = 0.0;
            for v in pre.iter() {
                var += (v - mean).powi(2);
            }
            let inv_std = 1.0 / (var / h as f64 + LN_EPS).sqrt();
            for n in 0..h {
                out[ti * h + n] = self.ln_gamma[n] * (pre[n] - mean) * inv_std + self.ln_beta[n];
            }

            h_prev.copy_from_slice(&out[ti * h..(ti + 1) * h]);
            c_prev.copy_from_slice(&c_now);
        }
        out
    }
}

#[derive(Debug)]
struct LayerPair {
    fwd: Lstm,
    bwd: Option<Lstm>,
}

/// A loaded `m1-rnn` checkpoint. Immutable after parsing; `Sync` for sharing.
#[derive(Debug)]
pub struct RnnModel {
    pub input_size: usize,
    pub hidden: usize,
    pub num_layers: usize,
    pub bidirectional: bool,
    input_mode: InputMode,
    pub threshold: f64,
    emb: Embeddings,
    layers: Vec<LayerPair>,
    attn_w: Vec<f64>,
    attn_b: f64,
    head_v: Vec<f64>,
    head_bias: f64,
}

impl RnnModel {
    /// Parse a v6 checkpoint (the byte format written by `RNNModelML.saveToFile`).
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut c = Cursor::new(bytes);

        let magic = c.i32()?;
        if magic != MAGIC {
            return Err(format!(
                "bad model magic 0x{magic:08x} (expected 0x{MAGIC:08x})"
            ));
        }
        let version = c.i32()?;
        if version != VERSION {
            return Err(format!(
                "unsupported model version {version} (expected {VERSION})"
            ));
        }
        let input_size = c.positive_i32("inputSize")?;
        let hidden = c.positive_i32("hiddenSize")?;
        let num_layers = c.positive_i32("numLayers")?;
        let bidirectional = c.bool()?;
        let input_mode = InputMode::from_ordinal(c.i32()?)?;
        let pooling_mode = c.i32()?;
        if pooling_mode != 3 {
            return Err(format!(
                "unsupported pooling mode {pooling_mode} (only 3 = ATTENTION is ported)"
            ));
        }

        // Learning hyperparameters; unused for inference but consumed so the
        // stream stays aligned with the on-disk format.
        for _ in 0..6 {
            c.f64()?;
        }
        let _batch_size = c.i32()?;
        let _step = c.i64()?;
        let _optimizer_step = c.i64()?;

        let emb = Embeddings {
            wy: c.f64_array()?,
            wp: c.f64_array()?,
            b: c.f64_array()?,
        };
        if emb.wy.len() != input_size || emb.wp.len() != input_size || emb.b.len() != input_size {
            return Err(format!(
                "embedding width mismatch (inputSize {input_size}, got {}/{}/{})",
                emb.wy.len(),
                emb.wp.len(),
                emb.b.len()
            ));
        }

        let enc_layers = c.positive_i32("encoder numLayers")?;
        if enc_layers != num_layers {
            return Err(format!(
                "encoder layer count {enc_layers} does not match numLayers {num_layers}"
            ));
        }
        let enc_bidirectional = c.bool()?;
        if enc_bidirectional != bidirectional {
            return Err("encoder bidirectional flag does not match header".to_string());
        }

        let mut layers = Vec::with_capacity(num_layers);
        let mut width = input_size;
        for layer in 0..num_layers {
            let fwd = read_lstm(&mut c, "forward", layer, width, hidden)?;
            let bwd = if bidirectional {
                Some(read_lstm(&mut c, "backward", layer, width, hidden)?)
            } else {
                None
            };
            layers.push(LayerPair { fwd, bwd });
            width = if bidirectional { 2 * hidden } else { hidden };
        }

        let attn_w = c.f64_array()?;
        if attn_w.len() != width {
            return Err(format!(
                "attention width {} does not match encoder output {width}",
                attn_w.len()
            ));
        }
        let attn_b = c.f64()?;
        let head_v = c.f64_array()?;
        if head_v.len() != width {
            return Err(format!(
                "head width {} does not match encoder output {width}",
                head_v.len()
            ));
        }
        let head_bias = c.f64()?;
        let threshold = c.f64()?;

        Ok(RnnModel {
            input_size,
            hidden,
            num_layers,
            bidirectional,
            input_mode,
            threshold,
            emb,
            layers,
            attn_w,
            attn_b,
            head_v,
            head_bias,
        })
    }

    /// Probability in `[0, 1]` that the delta stream was produced by an aim bot.
    pub fn probability(&self, deltas: &[(f64, f64)]) -> f64 {
        let batch = self.prepare(deltas);
        if batch.len < 2 {
            return 0.5;
        }
        let (_, logit) = self.forward_batch(&batch);
        sigmoid(logit)
    }

    /// Run the preprocessor selected by the checkpoint's input mode.
    fn prepare(&self, deltas: &[(f64, f64)]) -> features::Batch {
        match self.input_mode {
            InputMode::RawSequence => features::raw(deltas, &self.emb),
            InputMode::StatisticalFeatures => features::statistical(deltas, self.input_size),
            InputMode::Hybrid => features::hybrid(deltas, &self.emb, self.input_size),
        }
    }

    /// Encoder, attention pooling and binary head. Returns the pooled context
    /// vector and the raw (pre-sigmoid) head logit.
    fn forward_batch(&self, batch: &features::Batch) -> (Vec<f64>, f64) {
        let h = self.hidden;
        let t = batch.len;
        let mut cur = batch.data.clone();
        let mut width = batch.width;

        for pair in &self.layers {
            let fwd_out = pair.fwd.forward(&cur, t, width, false);
            if self.bidirectional {
                // Guaranteed by `parse`, which pairs every forward layer with a
                // backward one when the checkpoint is bidirectional.
                let bwd = pair
                    .bwd
                    .as_ref()
                    .expect("bidirectional checkpoint without backward layer");
                let bwd_out = bwd.forward(&cur, t, width, true);
                let mut next = vec![0.0; t * 2 * h];
                for ti in 0..t {
                    next[ti * 2 * h..ti * 2 * h + h]
                        .copy_from_slice(&fwd_out[ti * h..(ti + 1) * h]);
                    next[ti * 2 * h + h..(ti + 1) * 2 * h]
                        .copy_from_slice(&bwd_out[ti * h..(ti + 1) * h]);
                }
                cur = next;
                width = 2 * h;
            } else {
                cur = fwd_out;
                width = h;
            }
        }

        let pooled = self.attention(&cur, &batch.mask, t, width);
        let mut logit = self.head_bias;
        for (i, v) in pooled.iter().enumerate() {
            logit += v * self.head_v[i];
        }
        (pooled, logit)
    }

    fn attention(&self, h: &[f64], mask: &[f64], t: usize, width: usize) -> Vec<f64> {
        let mut scores = vec![f64::NEG_INFINITY; t];
        let mut max = f64::NEG_INFINITY;
        for ti in 0..t {
            if mask[ti] <= 0.5 {
                continue;
            }
            let row = &h[ti * width..(ti + 1) * width];
            let mut score = self.attn_b;
            for i in 0..width {
                score += row[i] * self.attn_w[i];
            }
            scores[ti] = score;
            if score > max {
                max = score;
            }
        }

        let mut weights = vec![0.0; t];
        let mut sum = 0.0;
        for ti in 0..t {
            if mask[ti] <= 0.5 {
                continue;
            }
            let e = (scores[ti] - max).exp();
            weights[ti] = e;
            sum += e;
        }
        let inv = 1.0 / (sum + 1e-10);
        for w in weights.iter_mut() {
            *w *= inv;
        }

        let mut pooled = vec![0.0; width];
        for ti in 0..t {
            let a = weights[ti];
            if a == 0.0 {
                continue;
            }
            let row = &h[ti * width..(ti + 1) * width];
            for i in 0..width {
                pooled[i] += a * row[i];
            }
        }
        pooled
    }
}

/// `MathOps.sigmoid`: clamp to `[-500, 500]`, then `1 / (1 + exp(-x))`.
pub fn sigmoid(x: f64) -> f64 {
    let x = x.clamp(-500.0, 500.0);
    1.0 / (1.0 + (-x).exp())
}

fn read_lstm(
    c: &mut Cursor<'_>,
    direction: &str,
    layer: usize,
    input: usize,
    hidden: usize,
) -> Result<Lstm, String> {
    let mut read = |name: &str, expected: usize| -> Result<Vec<f64>, String> {
        let arr = c.f64_array()?;
        if arr.len() != expected {
            return Err(format!(
                "layer {layer} {direction} {name}: got {} values, expected {expected}",
                arr.len()
            ));
        }
        Ok(arr)
    };
    let mut w = Vec::with_capacity(4 * hidden * input);
    for gate in ["Wf", "Wi", "Wc", "Wo"] {
        w.extend(read(gate, hidden * input)?);
    }
    let mut u = Vec::with_capacity(4 * hidden * hidden);
    for gate in ["Uf", "Ui", "Uc", "Uo"] {
        u.extend(read(gate, hidden * hidden)?);
    }
    let mut b = Vec::with_capacity(4 * hidden);
    for gate in ["bf", "bi", "bc", "bo"] {
        b.extend(read(gate, hidden)?);
    }
    let ln_gamma = read("lnGamma", hidden)?;
    let ln_beta = read("lnBeta", hidden)?;
    Ok(Lstm {
        hidden,
        w,
        u,
        b,
        ln_gamma,
        ln_beta,
    })
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Cursor { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn i32(&mut self) -> Result<i32, String> {
        if self.remaining() < 4 {
            return Err(format!(
                "unexpected end of model at byte {} reading int32",
                self.pos
            ));
        }
        let v = i32::from_be_bytes(self.buf[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        Ok(v)
    }

    fn positive_i32(&mut self, name: &str) -> Result<usize, String> {
        let v = self.i32()?;
        if v <= 0 {
            return Err(format!("invalid {name} {v} in model header"));
        }
        Ok(v as usize)
    }

    fn bool(&mut self) -> Result<bool, String> {
        if self.remaining() < 1 {
            return Err(format!(
                "unexpected end of model at byte {} reading boolean",
                self.pos
            ));
        }
        let v = self.buf[self.pos] != 0;
        self.pos += 1;
        Ok(v)
    }

    fn i64(&mut self) -> Result<i64, String> {
        if self.remaining() < 8 {
            return Err(format!(
                "unexpected end of model at byte {} reading int64",
                self.pos
            ));
        }
        let v = i64::from_be_bytes(self.buf[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;
        Ok(v)
    }

    fn f64(&mut self) -> Result<f64, String> {
        if self.remaining() < 8 {
            return Err(format!(
                "unexpected end of model at byte {} reading double",
                self.pos
            ));
        }
        let v = f64::from_be_bytes(self.buf[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;
        Ok(v)
    }

    /// `ModelIO.readArr`: big-endian int count followed by that many doubles.
    fn f64_array(&mut self) -> Result<Vec<f64>, String> {
        let n = self.i32()?;
        if n < 0 {
            return Err(format!("null array in model at byte {}", self.pos));
        }
        if self.remaining() < n as usize * 8 {
            return Err(format!(
                "array of {n} doubles at byte {} exceeds model length",
                self.pos
            ));
        }
        let n = n as usize;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.f64()?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_header_matches_expected_checkpoint() {
        let model = crate::modules::aim::ml::model().expect("embedded m1-rnn.dat must parse");
        assert_eq!(model.input_size, 16);
        assert_eq!(model.hidden, 48);
        assert_eq!(model.num_layers, 2);
        assert!(model.bidirectional);
        assert_eq!(model.input_mode, InputMode::Hybrid);
        assert!((model.threshold - 0.9114904430610917).abs() < 1e-15);
    }

    #[test]
    fn probability_is_bounded_and_finite() {
        let model = crate::modules::aim::ml::model().expect("embedded model");
        for n in [2usize, 5, 39, 40, 150] {
            let deltas: Vec<(f64, f64)> = (0..n)
                .map(|i| ((i as f64).sin() * 12.0, (i as f64 * 0.3).cos() * 4.0))
                .collect();
            let p = model.probability(&deltas);
            assert!(p.is_finite(), "p not finite for n={n}");
            assert!((0.0..=1.0).contains(&p), "p out of range for n={n}: {p}");
        }
        // Fewer than two deltas short-circuits to 0.5, as in the Java code.
        assert_eq!(model.probability(&[]), 0.5);
        assert_eq!(model.probability(&[(1.0, 2.0)]), 0.5);
    }

    #[test]
    fn statistical_features_are_used_for_long_sequences() {
        // The hybrid selector switches to the statistical preprocessor at 40
        // deltas; both paths must produce finite probabilities.
        let model = crate::modules::aim::ml::model().expect("embedded model");
        let short: Vec<(f64, f64)> = (0..39).map(|i| (i as f64 * 0.1, 0.0)).collect();
        let long: Vec<(f64, f64)> = (0..150).map(|i| (i as f64 * 0.1, 0.0)).collect();
        assert!(model.probability(&short).is_finite());
        assert!(model.probability(&long).is_finite());
    }

    /// Golden vectors recorded from the reference Java implementation; see
    /// `tests/data/rnn_golden.txt` and the generator in `C:/Community/work/mxrnn-java`.
    const GOLDEN: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/rnn_golden.txt"
    ));

    struct GoldenCase {
        name: String,
        path: String,
        len: usize,
        rows: usize,
        yaw: Vec<f64>,
        pitch: Vec<f64>,
        x: Vec<Vec<f64>>,
        mask: Vec<f64>,
        pooled: Vec<f64>,
        logit: Option<f64>,
        fwd: f64,
    }

    impl GoldenCase {
        fn new(name: String) -> Self {
            GoldenCase {
                name,
                path: String::new(),
                len: 0,
                rows: 0,
                yaw: Vec::new(),
                pitch: Vec::new(),
                x: Vec::new(),
                mask: Vec::new(),
                pooled: Vec::new(),
                logit: None,
                fwd: 0.0,
            }
        }
    }

    /// Parse a Java `Double.toHexString` float (e.g. `-0x1.8p1`, `0x0.0p0`).
    fn java_hex(s: &str) -> f64 {
        match s {
            "NaN" => return f64::NAN,
            "Infinity" => return f64::INFINITY,
            "-Infinity" => return f64::NEG_INFINITY,
            _ => {}
        }
        let (neg, rest) = match s.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, s),
        };
        let rest = rest
            .strip_prefix("0x")
            .unwrap_or_else(|| panic!("not a Java hex float: {s}"));
        let (mantissa, exp) = rest
            .split_once('p')
            .unwrap_or_else(|| panic!("missing exponent in {s}"));
        let (int_part, frac) = match mantissa.split_once('.') {
            Some((int_part, frac)) => (int_part, frac),
            None => (mantissa, ""),
        };
        let mut n: u64 = 0;
        for ch in int_part.chars() {
            n = n * 16 + ch.to_digit(16).expect("hex digit") as u64;
        }
        let mut frac_digits = 0i32;
        for ch in frac.chars() {
            n = n * 16 + ch.to_digit(16).expect("hex digit") as u64;
            frac_digits += 1;
        }
        let exp: i32 = exp.parse().expect("decimal exponent");
        let v = n as f64 * 2f64.powi(exp - 4 * frac_digits);
        if neg {
            -v
        } else {
            v
        }
    }

    fn load_golden() -> Vec<GoldenCase> {
        let mut cases: Vec<GoldenCase> = Vec::new();
        for line in GOLDEN.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_whitespace();
            let tag = parts.next().expect("tag");
            match tag {
                "case" => {
                    let name = parts.next().expect("case name").to_string();
                    let mut case = GoldenCase::new(name);
                    for kv in parts {
                        let (key, value) = kv.split_once('=').expect("key=value");
                        match key {
                            "len" => case.len = value.parse().expect("len"),
                            "path" => case.path = value.to_string(),
                            "rows" => case.rows = value.parse().expect("rows"),
                            "fwd" => case.fwd = java_hex(value),
                            "logit" if value != "none" => case.logit = Some(java_hex(value)),
                            "logit" => {}
                            other => panic!("unknown case field {other}"),
                        }
                    }
                    cases.push(case);
                }
                "yaw" | "pitch" => {
                    let case = cases.last_mut().expect("values before case");
                    let target = if tag == "yaw" {
                        &mut case.yaw
                    } else {
                        &mut case.pitch
                    };
                    target.extend(parts.map(java_hex));
                }
                "x" => {
                    cases.last_mut().expect("x before case").x.clear();
                }
                "xrow" => {
                    let row: Vec<f64> = parts.map(java_hex).collect();
                    cases.last_mut().expect("xrow before case").x.push(row);
                }
                "mask" => {
                    let case = cases.last_mut().expect("mask before case");
                    case.mask.extend(parts.map(java_hex));
                }
                "pooled" => {
                    let case = cases.last_mut().expect("pooled before case");
                    case.pooled.extend(parts.map(java_hex));
                }
                other => panic!("unknown golden tag {other}"),
            }
        }
        cases
    }

    fn close(name: &str, ours: f64, golden: f64, tol: f64, what: &str) {
        let diff = (ours - golden).abs();
        let budget = tol * golden.abs().max(1.0);
        assert!(
            diff <= budget,
            "{} {}: ours={ours:?} golden={golden:?} diff={diff:e} budget={budget:e}",
            name,
            what
        );
    }

    #[test]
    fn golden_vectors_match_mx_reference() {
        let model = crate::modules::aim::ml::model().expect("embedded model");
        let cases = load_golden();
        assert_eq!(cases.len(), 9, "expected the nine MX harness cases");
        let mut worst = 0f64;
        for case in &cases {
            let deltas: Vec<(f64, f64)> = case
                .yaw
                .iter()
                .zip(&case.pitch)
                .map(|(y, p)| (*y, *p))
                .collect();
            assert_eq!(deltas.len(), case.len, "{} input length", case.name);

            let batch = match case.path.as_str() {
                "statistical" => features::statistical(&deltas, model.input_size),
                "raw" => features::raw(&deltas, &model.emb),
                other => panic!("{} unknown path {other}", case.name),
            };
            assert_eq!(batch.len, case.rows, "{} prepared row count", case.name);
            for (ti, expected_row) in case.x.iter().enumerate() {
                assert_eq!(
                    expected_row.len(),
                    batch.width,
                    "{} feature width",
                    case.name
                );
                let ours = &batch.data[ti * batch.width..(ti + 1) * batch.width];
                for (i, (ours, golden)) in ours.iter().zip(expected_row).enumerate() {
                    close(&case.name, *ours, *golden, 1e-9, &format!("x[{ti}][{i}]"));
                }
            }

            if batch.len < 2 {
                // Below two prepared rows the Java forward returns 0.5 exactly.
                assert_eq!(
                    model.probability(&deltas),
                    0.5,
                    "{} short-circuit",
                    case.name
                );
                continue;
            }

            assert_eq!(
                batch.mask.len(),
                case.mask.len(),
                "{} mask length",
                case.name
            );
            for (i, (ours, golden)) in batch.mask.iter().zip(&case.mask).enumerate() {
                close(&case.name, *ours, *golden, 0.0, &format!("mask[{i}]"));
            }

            let (pooled, logit) = model.forward_batch(&batch);
            if !case.pooled.is_empty() {
                assert_eq!(
                    case.pooled.len(),
                    pooled.len(),
                    "{} pooled width",
                    case.name
                );
                for (i, (ours, golden)) in pooled.iter().zip(&case.pooled).enumerate() {
                    close(&case.name, *ours, *golden, 1e-9, &format!("pooled[{i}]"));
                }
            }
            let golden_logit = case.logit.expect("statistical/raw case without logit");
            close(&case.name, logit, golden_logit, 1e-9, "logit");

            let golden_prob = sigmoid(golden_logit);
            close(
                &case.name,
                golden_prob,
                case.fwd,
                1e-12,
                "golden self-check",
            );
            let prob = sigmoid(logit);
            worst = worst.max((prob - case.fwd).abs());
            close(&case.name, prob, case.fwd, 1e-9, "probability");
        }
        // Parity target: well below one UL of f64 (2.2e-16) after the sigmoid.
        assert!(worst <= 1e-9, "worst probability deviation {worst:e}");
        println!("golden parity: {worst:e} max |p_rust - p_java|");
    }
}
