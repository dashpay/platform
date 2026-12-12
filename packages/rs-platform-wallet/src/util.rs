//! Small crate-internal helpers shared across wallet modules.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Current wall-clock time in milliseconds since the Unix epoch.
///
/// Used only for display-only timestamps and cost rate-limiting (never as a
/// correctness-bearing ordering key), so a pre-epoch read falling back to `0`
/// is harmless.
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Current wall-clock time in seconds since the Unix epoch.
///
/// Pre-epoch reads return `0`, which upstream never expires.
pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Acquire a `std::sync::Mutex`, recovering the inner value if a previous
/// holder panicked.
pub(crate) fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
