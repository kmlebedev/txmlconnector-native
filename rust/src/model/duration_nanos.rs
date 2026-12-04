//! Serde helper: `std::time::Duration` as integer nanoseconds, like Go's JSON.

// No model field uses it today: the only Go `time.Duration` in the model
// (`Candles.ZoneBias`) can be negative and is stored as `i64` nanoseconds.
#![allow(dead_code)]

use std::time::Duration;

use serde::Serializer;

/// Serializes a duration as whole nanoseconds, saturating at `i64::MAX`
/// (the range of a Go `time.Duration`).
pub fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_i64(i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}
