use std::fmt;

const NANOS: i64 = 1_000_000_000;
const SECS_PER_DAY: i64 = 86_400;

/// A UTC instant with nanosecond resolution (Unix nanoseconds).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Timestamp(i64);

impl Timestamp {
    /// The Go zero time, `0001-01-01T00:00:00Z`. Year 1 is outside the range of
    /// `i64` Unix nanoseconds (1677..2262), so it is the `i64::MIN` sentinel;
    /// `from_civil` saturates to it and `Display` prints the Go zero time.
    pub const ZERO: Timestamp = Timestamp(i64::MIN);

    /// Builds a timestamp from Unix nanoseconds.
    pub const fn from_unix_nanos(n: i64) -> Self {
        Self(n)
    }

    /// Returns Unix nanoseconds.
    pub const fn unix_nanos(self) -> i64 {
        self.0
    }

    /// Builds a UTC timestamp from civil date and time fields.
    pub fn from_civil(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32, nanos: u32) -> Self {
        let days = days_from_civil(i64::from(y), i64::from(mo), i64::from(d));
        let secs = days * SECS_PER_DAY + i64::from(h) * 3600 + i64::from(mi) * 60 + i64::from(s);
        let total = i128::from(secs) * i128::from(NANOS) + i128::from(nanos);
        Self(total.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
    }

    /// Returns `(year, month, day, hour, minute, second, nanos)` in UTC.
    fn civil(self) -> (i64, u32, u32, u32, u32, u32, u32) {
        let secs = self.0.div_euclid(NANOS);
        let nanos = self.0.rem_euclid(NANOS) as u32;
        let days = secs.div_euclid(SECS_PER_DAY);
        let rem = secs.rem_euclid(SECS_PER_DAY) as u32;
        let (y, m, d) = civil_from_days(days);
        (y, m, d, rem / 3600, rem % 3600 / 60, rem % 60, nanos)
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
        if *self == Self::ZERO {
            return f.write_str("0001-01-01T00:00:00Z");
        }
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
    let (y, mo, d) = (
        dp.next()?.parse().ok()?,
        dp.next()?.parse().ok()?,
        dp.next()?.parse().ok()?,
    );
    let mut tp = time.splitn(3, ':');
    let (h, mi, sec) = (
        tp.next()?.parse().ok()?,
        tp.next()?.parse().ok()?,
        tp.next()?.parse().ok()?,
    );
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

    #[cfg(feature = "serde")]
    #[test]
    fn timestamp_parse_roundtrip() {
        for t in [
            Timestamp::ZERO,
            Timestamp::from_unix_nanos(0),
            Timestamp::from_civil(2026, 1, 2, 10, 0, 0, 500_000_000),
            Timestamp::from_civil(2024, 2, 29, 23, 59, 59, 123_456_789),
        ] {
            assert_eq!(parse(&t.to_string()), Some(t));
        }
        assert_eq!(parse("garbage"), None);
    }
}
