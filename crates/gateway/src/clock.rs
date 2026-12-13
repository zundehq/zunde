//! The one place the gateway reads the clock. `core` never does; it is
//! handed the time.
//!
//! There are two clocks. [`now`] is the date and time, which the operator
//! can set. [`since_start`] only goes forward, and measures how long a
//! request for approval may wait: setting the machine's clock back does not
//! give such a request more time.

use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use platform_core::time::{SinceStart, Timestamp};

/// The time now, or `None` if the machine's clock cannot be read as a time
/// after 1970. A caller that gets `None` cannot finish its checks.
pub fn now() -> Option<Timestamp> {
    let since_1970 = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(since_1970.as_millis())
        .ok()
        .map(Timestamp::from_millis)
}

/// How long this process has been running, counted from the first time this
/// is asked, which is as the gateway starts. Time while the machine is
/// asleep is not counted.
///
/// A time too long to count is given as the longest there is, at which
/// every request for approval has run out.
pub fn since_start() -> SinceStart {
    static STARTED: OnceLock<Instant> = OnceLock::new();
    let running = STARTED.get_or_init(Instant::now).elapsed();
    SinceStart::from_millis(u64::try_from(running.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_since_the_start_never_goes_back() {
        let first = since_start();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let second = since_start();
        assert!(second > first, "{first:?} then {second:?}");
    }
}
