//! L4AC detection engine as a library.
//!
//! The binary (`src/main.rs`) is only the process wiring around these modules:
//! shared-memory reader, WebUI, one-shot helpers. Keeping the engine in a
//! library is what lets `tests/` drive the detector, the ring decoder and the
//! replay regression runner in-process.

pub mod modules;
pub mod clock;
pub mod cmd;
pub mod debug;
pub mod detector;
pub mod ipc;
pub mod policy;
pub mod record;
pub mod replay;
pub mod serve;
pub mod state;
pub mod web;
