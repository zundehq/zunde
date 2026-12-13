//! Named places where a test can make the gateway stop dead, as a kill
//! would, to see what the ledger holds afterwards. A power cut is not the
//! same: the operating system stays up here and keeps what was written.
//!
//! In an ordinary build [`reached`] does nothing and the names cost nothing.
//! Built with the `crash-points` feature, the gateway reads
//! `GATEWAY_CRASH_AT=<name>` or `GATEWAY_CRASH_AT=<name>:<n>` and aborts the
//! `n`th time it reaches that place, with no clean-up of any kind.
//! See `docs/decisions/0012`.

/// Every place: first those of a tool call, in the order one call passes
/// them, then the two of a model call.
#[cfg(feature = "crash-points")]
pub const NAMES: [&str; 8] = [
    "before_intent",
    "after_intent_durable",
    "after_send",
    "after_receipt_durable",
    "after_verify",
    "after_resolution_durable",
    "after_model_call_reserved",
    "after_model_reply_passed",
];

#[cfg(not(feature = "crash-points"))]
#[inline(always)]
pub fn reached(_name: &'static str) {}

#[cfg(feature = "crash-points")]
pub fn reached(name: &'static str) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TIMES_REACHED: AtomicU64 = AtomicU64::new(0);

    let Ok(wanted) = std::env::var("GATEWAY_CRASH_AT") else {
        return;
    };
    let (wanted_name, wanted_time) = match wanted.split_once(':') {
        Some((wanted_name, time)) => (wanted_name, time.parse().unwrap_or(1)),
        None => (wanted.as_str(), 1),
    };
    if wanted_name == name
        && TIMES_REACHED
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1)
            == wanted_time
    {
        std::process::abort();
    }
}

/// Says that this build has crash points, and stops it from starting if it
/// is asked for a place that does not exist or a count that is not 1 or
/// more: a test with a misspelt request would otherwise pass without
/// testing anything.
#[cfg(feature = "crash-points")]
pub fn check_request() -> Result<(), String> {
    eprintln!("gateway: this build has crash points. It is for tests and must never be released.");
    match std::env::var("GATEWAY_CRASH_AT") {
        Ok(wanted) => {
            let (name, time) = match wanted.split_once(':') {
                Some((name, time)) => (name, time.parse::<u64>().ok()),
                None => (wanted.as_str(), Some(1)),
            };
            if !NAMES.contains(&name) {
                return Err(format!("GATEWAY_CRASH_AT names no crash point: {name}"));
            }
            if time.is_none_or(|time| time == 0) {
                return Err(format!(
                    "GATEWAY_CRASH_AT must end in a count of 1 or more, or in no count: {wanted}"
                ));
            }
            Ok(())
        }
        Err(_) => Ok(()),
    }
}
