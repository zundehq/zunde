//! Points in time, handed in by the caller. Nothing in this package reads a
//! clock, so every rule that depends on time can be tested with any time.

/// Milliseconds since the start of 1970, in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Timestamp(i64);

impl Timestamp {
    pub const fn from_millis(millis: i64) -> Timestamp {
        Timestamp(millis)
    }

    pub fn millis(self) -> i64 {
        self.0
    }
}

/// Milliseconds since the gateway started, on a clock that only goes
/// forward. Changing the machine's clock does not change it.
///
/// It measures the time a request for approval may wait. A date would not
/// do: setting the machine's clock back would bring a request whose time
/// had run out back to life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SinceStart(u64);

impl SinceStart {
    pub const fn from_millis(millis: u64) -> SinceStart {
        SinceStart(millis)
    }

    /// This moment and `millis` more. It stops at the largest value there
    /// is and never wraps round to an early one.
    pub fn plus_millis(self, millis: u64) -> SinceStart {
        SinceStart(self.0.saturating_add(millis))
    }

    /// How long it is from this moment to a later one. Zero if `later` is
    /// not later.
    pub fn millis_until(self, later: SinceStart) -> u64 {
        later.0.saturating_sub(self.0)
    }
}
