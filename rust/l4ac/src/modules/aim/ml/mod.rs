//! Ported MX (`Millennium` v5) `m1-rnn` rotation model.
//!
//! The model is the same artifact MX ships in
//! `src/main/resources/ml/m1-rnn.dat` (version 6 checkpoint, Bi-LSTM with
//! attention pooling, 16 input features / 48 hidden units / 2 layers). It is
//! embedded into the binary with [`include_bytes!`] so L4AC needs no external
//! model path and deployments cannot drift from the code.
//!
//! The model only looks at the *deltas* of consecutive rotations in a short
//! combat window; it knows nothing about game state, so it is fed by the
//! `AIM_ML_*` checks from the detector's per-command rotation stream.
//!
//! Provenance: `C:\Community\references\MX-Project-master`
//! (`millennium/ml/logic/RNNModelML`, `millennium/ml/rnn/...`).

pub mod features;
pub mod net;
pub mod rnn;

use std::sync::OnceLock;

use net::RnnModel;

/// The embedded model, parsed on first use.
///
/// `None` if the embedded asset is corrupt; callers treat that as "no model".
static MODEL: OnceLock<Option<RnnModel>> = OnceLock::new();

/// Return the parsed embedded model.
///
/// Parsing is deterministic and cheap (~65 KB); the `OnceLock` keeps a single
/// instance for every rule that needs it.
pub fn model() -> Option<&'static RnnModel> {
    MODEL
        .get_or_init(|| {
            match RnnModel::parse(include_bytes!("../../../../assets/rnn/m1-rnn.dat")) {
                Ok(model) => Some(model),
                Err(_) => None,
            }
        })
        .as_ref()
}
