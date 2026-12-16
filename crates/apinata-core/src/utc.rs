//! Instants as UTC text, through one clamp from `SystemTime`.

use std::time::{SystemTime, UNIX_EPOCH};

use jiff::Timestamp;

/// `at` as a timestamp, clamped to the years -9999 to 9999 the formats can write.
pub(crate) fn timestamp(at: SystemTime) -> Timestamp {
    Timestamp::try_from(at).unwrap_or(if at > UNIX_EPOCH {
        Timestamp::MAX
    } else {
        Timestamp::MIN
    })
}

/// `at` as RFC 3339 UTC with milliseconds: `2030-01-02T03:04:05.123Z`.
pub(crate) fn millis(at: SystemTime) -> String {
    timestamp(at).strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// `at` as RFC 3339 UTC to the second: `2030-01-02T03:04:05Z`.
pub(crate) fn seconds(at: SystemTime) -> String {
    timestamp(at).strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}
