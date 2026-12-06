use std::fmt;

const NANOS: i64 = 1_000_000_000;
const SECS_PER_DAY: i64 = 86_400;

/// A UTC instant with nanosecond resolution, stored as Unix seconds plus
/// nanoseconds. It covers the Go zero time (year 1) without a sentinel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Timestamp {
    secs: i64,
    nanos: u32,
}

impl Default for Timestamp {
    /// Go's zero `time.Time` is year 1, not the Unix epoch.
    fn default() -> Self {
        Self::ZERO
    }
}

impl Timestamp {
    /// The Go zero time, `0001-01-01T00:00:00Z`.
    pub const ZERO: Timestamp = Timestamp {
        secs: -62_135_596_800,
        nanos: 0,
    };

    /// Builds a timestamp from Unix nanoseconds.
    pub const fn from_unix_nanos(n: i64) -> Self {
        Self {
            secs: n.div_euclid(NANOS),
            nanos: n.rem_euclid(NANOS) as u32,
        }
    }

    /// Builds a timestamp from whole Unix seconds (Go `time.Unix(secs, 0)`); exact for any
    /// `i64`.
    pub const fn from_unix_secs(secs: i64) -> Self {
        Self { secs, nanos: 0 }
    }

    /// Returns Unix nanoseconds, saturating to `i64::MIN`/`i64::MAX` for
    /// instants outside 1677-09-21..2262-04-11 (e.g. [`Timestamp::ZERO`]).
    pub fn unix_nanos(self) -> i64 {
        let total = i128::from(self.secs) * i128::from(NANOS) + i128::from(self.nanos);
        total.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    /// Whole Unix seconds (floor), exact for any instant.
    pub const fn unix_seconds(self) -> i64 {
        self.secs
    }

    /// Nanoseconds within the second, `0..1_000_000_000`.
    pub const fn subsec_nanos(self) -> u32 {
        self.nanos
    }

    /// Builds a UTC timestamp from civil date and time fields.
    pub fn from_civil(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32, nanos: u32) -> Self {
        let days = days_from_civil(i64::from(y), i64::from(mo), i64::from(d));
        let secs = days * SECS_PER_DAY + i64::from(h) * 3600 + i64::from(mi) * 60 + i64::from(s);
        Self {
            secs: secs + i64::from(nanos / 1_000_000_000),
            nanos: nanos % 1_000_000_000,
        }
    }

    /// Builds a timestamp from Unix seconds plus a signed nanosecond offset
    /// (Go `time.Unix(sec, 0).Add(d)`); saturates instead of overflowing.
    pub(crate) fn from_unix_secs_offset(secs: i64, offset_nanos: i64) -> Self {
        let secs = secs.saturating_add(offset_nanos.div_euclid(NANOS));
        Self {
            secs,
            nanos: offset_nanos.rem_euclid(NANOS) as u32,
        }
    }

    /// Returns `(year, month, day, hour, minute, second, nanos)` in UTC.
    pub(crate) fn civil(self) -> (i64, u32, u32, u32, u32, u32, u32) {
        let days = self.secs.div_euclid(SECS_PER_DAY);
        let rem = self.secs.rem_euclid(SECS_PER_DAY) as u32;
        let (y, m, d) = civil_from_days(days);
        (y, m, d, rem / 3600, rem % 3600 / 60, rem % 60, self.nanos)
    }
}

// Howard Hinnant's days_from_civil: days since 1970-01-01.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

// Howard Hinnant's civil_from_days.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Formats like Go `time.RFC3339Nano`: the fraction has no trailing zeros
/// and is omitted when zero.
impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (y, mo, d, h, mi, s, ns) = self.civil();
        write!(f, "{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}")?;
        if ns != 0 {
            let frac = format!("{ns:09}");
            write!(f, ".{}", frac.trim_end_matches('0'))?;
        }
        f.write_str("Z")
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for Timestamp {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Timestamp {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        parse(&s).ok_or_else(|| serde::de::Error::custom(format!("invalid timestamp {s:?}")))
    }
}

#[cfg(feature = "serde")]
fn parse(s: &str) -> Option<Timestamp> {
    let s = s.strip_suffix('Z')?;
    let (main, frac) = match s.split_once('.') {
        Some((m, f)) => (m, f),
        None => (s, ""),
    };
    let (date, time) = main.split_once('T')?;
    let mut dp = date.splitn(3, '-');
    let (y, mo, d): (i32, u32, u32) = (
        dp.next()?.parse().ok()?,
        dp.next()?.parse().ok()?,
        dp.next()?.parse().ok()?,
    );
    let mut tp = time.splitn(3, ':');
    let (h, mi, sec): (u32, u32, u32) = (
        tp.next()?.parse().ok()?,
        tp.next()?.parse().ok()?,
        tp.next()?.parse().ok()?,
    );
    let leap_year = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days_in_month = match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap_year => 29,
        2 => 28,
        _ => return None,
    };
    if d == 0 || d > days_in_month || h >= 24 || mi >= 60 || sec >= 60 {
        return None;
    }
    if frac.len() > 9 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let nanos = if frac.is_empty() {
        0
    } else {
        format!("{frac:0<9}").parse().ok()?
    };
    Some(Timestamp::from_civil(y, mo, d, h, mi, sec, nanos))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_rfc3339_nano() {
        assert_eq!(
            Timestamp::from_unix_nanos(0).to_string(),
            "1970-01-01T00:00:00Z"
        );
        assert_eq!(
            Timestamp::from_civil(2026, 1, 2, 10, 0, 0, 500_000_000).to_string(),
            "2026-01-02T10:00:00.5Z"
        );
        assert_eq!(Timestamp::ZERO.to_string(), "0001-01-01T00:00:00Z");
        assert_eq!(Timestamp::from_civil(1, 1, 1, 0, 0, 0, 0), Timestamp::ZERO);
        assert_eq!(
            Timestamp::from_civil(2024, 2, 29, 23, 59, 59, 123_456_789).to_string(),
            "2024-02-29T23:59:59.123456789Z"
        );
    }

    #[test]
    fn timestamp_edges() {
        assert_eq!(
            Timestamp::from_unix_nanos(-1).to_string(),
            "1969-12-31T23:59:59.999999999Z"
        );
        assert_eq!(
            Timestamp::from_unix_nanos(i64::MAX).to_string(),
            "2262-04-11T23:47:16.854775807Z"
        );
        assert_eq!(
            Timestamp::from_unix_nanos(i64::MIN).to_string(),
            "1677-09-21T00:12:43.145224192Z"
        );
        assert_ne!(Timestamp::from_unix_nanos(i64::MIN), Timestamp::ZERO);
        assert_eq!(Timestamp::from_unix_nanos(-1).unix_seconds(), -1);
        assert_eq!(Timestamp::from_unix_nanos(-1).subsec_nanos(), 999_999_999);
        assert_eq!(Timestamp::from_unix_nanos(5).unix_nanos(), 5);
        assert_eq!(Timestamp::ZERO.unix_nanos(), i64::MIN); // saturates
        assert_eq!(Timestamp::ZERO.unix_seconds(), -62_135_596_800);
    }

    #[test]
    fn timestamp_default_is_zero() {
        assert_eq!(Timestamp::default(), Timestamp::ZERO);
    }

    #[test]
    fn timestamp_pre_1677_is_not_zero() {
        let t = Timestamp::from_civil(1600, 1, 1, 0, 0, 0, 0);
        assert_ne!(t, Timestamp::ZERO);
        assert_eq!(t.to_string(), "1600-01-01T00:00:00Z");
    }

    #[cfg(feature = "serde")]
    #[test]
    fn timestamp_parse_roundtrip() {
        for t in [
            Timestamp::ZERO,
            Timestamp::from_unix_nanos(0),
            Timestamp::from_civil(1600, 1, 1, 0, 0, 0, 0),
            Timestamp::from_civil(2026, 1, 2, 10, 0, 0, 500_000_000),
            Timestamp::from_civil(2024, 2, 29, 23, 59, 59, 123_456_789),
        ] {
            assert_eq!(parse(&t.to_string()), Some(t));
        }
        assert_eq!(parse("garbage"), None);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn timestamp_deserialize_validates_calendar_fields() {
        for invalid in [
            "\"2026-02-30T00:00:00Z\"",
            "\"2025-02-29T00:00:00Z\"",
            "\"1900-02-29T00:00:00Z\"",
            "\"2026-00-01T00:00:00Z\"",
            "\"2026-13-01T00:00:00Z\"",
            "\"2026-04-31T00:00:00Z\"",
            "\"2026-01-00T00:00:00Z\"",
            "\"2026-01-01T24:00:00Z\"",
            "\"2026-01-01T25:00:00Z\"",
            "\"2026-01-01T00:60:00Z\"",
            "\"2026-01-01T00:00:60Z\"",
        ] {
            assert!(
                serde_json::from_str::<Timestamp>(invalid).is_err(),
                "accepted {invalid}"
            );
        }

        for valid in [
            "\"2024-02-29T00:00:00Z\"",
            "\"2000-02-29T00:00:00Z\"",
            "\"2024-02-29T23:59:59.123456789Z\"",
        ] {
            let timestamp = serde_json::from_str::<Timestamp>(valid).unwrap();
            assert_eq!(serde_json::to_string(&timestamp).unwrap(), valid);
        }
    }
}
