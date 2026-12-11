//! One file per detection rule, grouped by subject.
//!
//! Every rule is a small struct that owns only the state it needs and
//! implements [`Check`]. `detector.rs` feeds each event to every check and
//! turns a returned detail string into an alert; the violation level of the
//! alert comes from the rule name, so weights stay configurable in one place.
//!
//! Adding a rule means: add a file under the matching `modules/<group>/`
//! directory (or at the top level for a one-off rule), implement `Check`, add
//! the module and the constructor to the lists below, and (optionally) add a
//! default weight in `detector::DEFAULT_WEIGHTS`.
pub mod aim;
pub mod cmd;
pub mod conn_flood;
pub mod fire_rate;
pub mod movement;
pub mod parse;
pub mod rotation;
pub mod teleport;

use crate::clock::Stamp;
use crate::debug::DebugBook;
use crate::detector::SlotState;

/// One event from the shared memory ring, already decoded into the pieces every
/// rule may want. `text` is the raw payload, for rules that parse extra fields.
pub struct Ev<'a> {
    pub etype: u16,
    pub slot: u32,
    /// engine tick the record was produced on (recorded, not synthesised)
    pub tick: u32,
    pub now: Stamp,
    pub text: &'a str,
}

/// Read-only view of the rest of the server, so a rule can compare one player
/// against the others (aim lock needs enemy eye positions).
pub struct World {
    /// Eye samples of every *other* slot, at most 1.5 s old.
    pub enemies: Vec<(u32, parse::EyeSample)>,
    /// Server tick rate in Hz, i.e. `1.0 / tick_interval`.
    pub tick_rate: f64,
}

impl World {
    /// Nearest enemy eye to `va`, as `(slot, aim error in degrees)`.
    ///
    /// The aim rules report which slot the view snapped onto, so they walk
    /// `enemies` directly; this helper is for rules that only need the error.
    pub fn nearest_eye(&self, eye: [f32; 3], va: [f32; 3]) -> Option<(u32, f32)> {
        let mut best: Option<(u32, f32)> = None;
        for (slot, e) in &self.enemies {
            let err = parse::aim_error(eye, va, e.eye);
            if best.map(|(_, b)| err < b).unwrap_or(true) {
                best = Some((*slot, err));
            }
        }
        best
    }
}

/// A single detection rule.
pub trait Check: Send {
    /// Uppercase rule name; also the key in the config `[weights]` section and
    /// the string that shows up in the WebUI.
    fn name(&self) -> &'static str;

    /// Called for every event. Return a human readable detail to raise an
    /// alert, or `None` to stay quiet. `dbg` is the shared debug channel: rules
    /// publish their reasoning there (see [`DebugBook::note`]) instead of
    /// buffering their own logs, so the WebUI shows one card per player.
    fn observe(
        &mut self,
        ev: &Ev<'_>,
        slot: &mut SlotState,
        world: &World,
        dbg: &mut DebugBook,
    ) -> Option<String>;

    /// The slot disconnected: drop its state so the next player to inherit the
    /// slot does not inherit its history.
    fn forget(&mut self, _slot: u32) {}

    /// A new level started: forget angle / command-sequence baselines, because
    /// ticks and spawn angles are rewritten for everybody.
    fn reset(&mut self) {}

    /// Drop every per-slot buffer. Called when a rule is disabled or re-enabled
    /// from the WebUI, so a stale window cannot be scored after a re-enable.
    fn clear(&mut self) {}
}

/// Every rule, cheapest first.
pub fn all() -> Vec<Box<dyn Check>> {
    vec![
        Box::new(aim::AimStatistics::default()),
        Box::new(aim::AimComplex::default()),
        Box::new(aim::AimAnalysis::default()),
        Box::new(aim::AimConstant::default()),
        Box::new(aim::AimInvalid::default()),
        Box::new(aim::AimSmooth::default()),
        Box::new(aim::AimFactor::default()),
        Box::new(aim::AimBasic::default()),
        Box::new(aim::Aimbot::default()),
        Box::new(aim::ml::rnn::Unusual::default()),
        Box::new(aim::ml::rnn::Strange::default()),
        Box::new(aim::ml::rnn::Suspected::default()),
        Box::new(cmd::CmdSeq::default()),
        Box::new(cmd::CmdRate::default()),
        Box::new(cmd::CmdBurst::default()),
        Box::new(cmd::CmdFlood::default()),
        Box::new(conn_flood::ConnFlood::default()),
        Box::new(teleport::Teleport::default()),
        Box::new(movement::SpeedHack::default()),
        Box::new(rotation::Rotation::default()),
        Box::new(fire_rate::FireRate::default()),
    ]
}
