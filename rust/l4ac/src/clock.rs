//! Event timestamps as plain integers, so detection never depends on the wall
//! clock.
//!
//! Every rule that has a time window used to call `Instant::elapsed()`, which
//! makes a replay depend on how fast this process happened to run: the same
//! recorded session scored differently on every machine, and a whole replay
//! finished in a few milliseconds so every rate window collapsed. Events now
//! carry a [`Stamp`] instead:
//!
//! * live: milliseconds of `GetTickCount64()`, taken when the record was read;
//! * replay: the `t` value the recorder wrote next to the record.
//!
//! Both are monotonic milliseconds, so the rules only ever subtract them. The
//! same input file therefore produces the same alerts, tick for tick.

/// A monotonic millisecond timestamp.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Stamp(pub u64);

impl Stamp {
    pub const ZERO: Stamp = Stamp(0);

    pub fn from_millis(ms: u64) -> Stamp {
        Stamp(ms)
    }

    pub fn millis(self) -> u64 {
        self.0
    }

    /// Milliseconds since `earlier`; 0 if the stamps are out of order (a clock
    /// step backwards must never produce a negative window).
    pub fn since(self, earlier: Stamp) -> u64 {
        self.0.saturating_sub(earlier.0)
    }

    pub fn since_secs_f32(self, earlier: Stamp) -> f32 {
        self.since(earlier) as f32 / 1000.0
    }

    pub fn since_secs_f64(self, earlier: Stamp) -> f64 {
        self.since(earlier) as f64 / 1000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_saturates_on_backwards_stamps() {
        let a = Stamp::from_millis(1000);
        let b = Stamp::from_millis(400);
        assert_eq!(a.since(b), 600);
        assert_eq!(b.since(a), 0);
        assert!((a.since_secs_f32(b) - 0.6).abs() < 1e-6);
        assert!((a.since_secs_f64(b) - 0.6).abs() < 1e-9);
    }
}
