//! The host local time zone without dependencies, as Go's `time.Local` resolves it on Unix
//! (`zoneinfo_unix.go`, `zoneinfo_read.go`, `zoneinfo.go` `tzset`): `$TZ`, `/etc/localtime`, TZif
//! v1/v2/v3 files and the POSIX TZ footer for instants past the last transition.
//!
//! The DLL's `get_servtime_difference` compares the server wall clock with the *local* wall clock,
//! so the offset of the host zone is needed (docs/protocol/commands.md). On Windows, or when no
//! zone can be loaded, the zone is UTC, exactly like Go's fallback ("Fall back to UTC"); the
//! Windows registry is not read.

use std::path::Path;
use std::sync::OnceLock;

const SECS_PER_HOUR: i64 = 3600;
const SECS_PER_DAY: i64 = 86_400;
/// Go `alpha`: the instant the synthetic first transition of a transition-less zone gets.
const ALPHA: i64 = i64::MIN;

/// A loaded time zone: the part of Go's `Location` that the offset needs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Zone {
    /// (when, zone index) sorted by `when`.
    tx: Vec<(i64, usize)>,
    /// (UTC offset in seconds, is DST).
    zones: Vec<(i32, bool)>,
    /// The POSIX TZ string of the TZif footer.
    extend: String,
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn be32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
}

impl Zone {
    /// UTC.
    pub(crate) fn utc() -> Zone {
        Zone::default()
    }

    /// Go `LoadLocationFromTZData`; `None` for malformed data.
    pub(crate) fn from_tzif(data: &[u8]) -> Option<Zone> {
        let mut d = Cursor(data);
        if d.take(4)? != b"TZif" {
            return None;
        }
        let version = match d.take(1)?[0] {
            0 => 1,
            b'2' => 2,
            b'3' => 3,
            _ => return None,
        };
        d.take(15)?;
        // isutc, isstd, leap, time, type, char
        let mut n = [0usize; 6];
        for v in &mut n {
            *v = d.be32()? as usize;
        }
        let mut is64 = false;
        if version > 1 {
            // Skip the V1 data, then read the second header.
            d.take(n[3] * 5 + n[4] * 6 + n[5] + n[2] * 8 + n[1] + n[0])?;
            if d.take(4)? != b"TZif" {
                return None;
            }
            d.take(16)?;
            for v in &mut n {
                *v = d.be32()? as usize;
            }
            is64 = true;
        }
        let size = if is64 { 8 } else { 4 };
        let tx_times = d.take(n[3].checked_mul(size)?)?;
        let tx_zones = d.take(n[3])?;
        let zone_data = d.take(n[4].checked_mul(6)?)?;
        d.take(n[5])?; // abbreviations
        d.take(n[2].checked_mul(size + 4)?)?; // leap seconds
        d.take(n[1])?;
        d.take(n[0])?;
        let mut extend = String::new();
        if is64 {
            let rest = d.0;
            if rest.len() > 2 && rest[0] == b'\n' && rest[rest.len() - 1] == b'\n' {
                extend = String::from_utf8_lossy(&rest[1..rest.len() - 1]).into_owned();
            }
        }
        if n[4] == 0 {
            return None;
        }
        let mut zones = Vec::with_capacity(n[4]);
        for i in 0..n[4] {
            let z = &zone_data[i * 6..i * 6 + 6];
            let off = i32::from_be_bytes(z[..4].try_into().ok()?);
            zones.push((off, z[4] != 0));
        }
        let mut tx = Vec::with_capacity(n[3].max(1));
        for (i, &zi) in tx_zones.iter().enumerate() {
            let zi = usize::from(zi);
            if zi >= zones.len() {
                return None;
            }
            let b = &tx_times[i * size..(i + 1) * size];
            let when = if is64 {
                i64::from_be_bytes(b.try_into().ok()?)
            } else {
                i64::from(i32::from_be_bytes(b.try_into().ok()?))
            };
            tx.push((when, zi));
        }
        if tx.is_empty() {
            // A fake transition to cover all time.
            tx.push((ALPHA, 0));
        }
        Some(Zone { tx, zones, extend })
    }

    /// Go `lookupFirstZone`: the zone used before the first transition.
    fn first_zone(&self) -> usize {
        // Case 1.
        if !self.tx.iter().any(|&(_, i)| i == 0) {
            return 0;
        }
        // Case 2.
        if let Some(&(_, first)) = self.tx.first()
            && self.zones[first].1
        {
            for zi in (0..first).rev() {
                if !self.zones[zi].1 {
                    return zi;
                }
            }
        }
        // Case 3.
        self.zones.iter().position(|z| !z.1).unwrap_or(0)
    }

    /// The UTC offset in seconds at the Unix instant `unix` (Go `Location.lookup`).
    pub(crate) fn offset_at(&self, unix: i64) -> i32 {
        if self.zones.is_empty() {
            return 0;
        }
        if self.tx.is_empty() || unix < self.tx[0].0 {
            return self.zones[self.first_zone()].0;
        }
        // The last transition at or before `unix`.
        let lo = self.tx.partition_point(|&(when, _)| when <= unix) - 1;
        let zone = self.zones[self.tx[lo].1];
        if lo == self.tx.len() - 1
            && !self.extend.is_empty()
            && let Some(off) = tzset(&self.extend, unix)
        {
            return off;
        }
        zone.0
    }
}

#[derive(Clone, Copy)]
enum RuleKind {
    Julian,
    Doy,
    MonthWeekDay,
}

#[derive(Clone, Copy)]
struct Rule {
    kind: RuleKind,
    day: i64,
    week: i64,
    mon: i64,
    /// Seconds after local midnight.
    time: i64,
}

fn tzset_name(s: &str) -> Option<(&str, &str)> {
    if s.is_empty() {
        return None;
    }
    if !s.starts_with('<') {
        for (i, c) in s.char_indices() {
            if matches!(c, '0'..='9' | ',' | '-' | '+') {
                if i < 3 {
                    return None;
                }
                return Some((&s[..i], &s[i..]));
            }
        }
        if s.len() < 3 {
            return None;
        }
        return Some((s, ""));
    }
    let i = s.find('>')?;
    Some((&s[1..i], &s[i + 1..]))
}

fn tzset_num(s: &str, min: i64, max: i64) -> Option<(i64, &str)> {
    if s.is_empty() {
        return None;
    }
    let mut num = 0i64;
    for (i, c) in s.char_indices() {
        if !c.is_ascii_digit() {
            if i == 0 || num < min {
                return None;
            }
            return Some((num, &s[i..]));
        }
        num = num * 10 + i64::from(c as u8 - b'0');
        if num > max {
            return None;
        }
    }
    if num < min {
        return None;
    }
    Some((num, ""))
}

fn tzset_offset(mut s: &str) -> Option<(i64, &str)> {
    if s.is_empty() {
        return None;
    }
    let mut neg = false;
    if let Some(r) = s.strip_prefix('+') {
        s = r;
    } else if let Some(r) = s.strip_prefix('-') {
        s = r;
        neg = true;
    }
    let (hours, r) = tzset_num(s, 0, 24 * 7)?;
    s = r;
    let mut off = hours * SECS_PER_HOUR;
    let sign = |o: i64| if neg { -o } else { o };
    if !s.starts_with(':') {
        return Some((sign(off), s));
    }
    let (mins, r) = tzset_num(&s[1..], 0, 59)?;
    s = r;
    off += mins * 60;
    if !s.starts_with(':') {
        return Some((sign(off), s));
    }
    let (secs, r) = tzset_num(&s[1..], 0, 59)?;
    off += secs;
    Some((sign(off), r))
}

fn tzset_rule(s: &str) -> Option<(Rule, &str)> {
    if s.is_empty() {
        return None;
    }
    let mut r = Rule {
        kind: RuleKind::Doy,
        day: 0,
        week: 0,
        mon: 0,
        time: 0,
    };
    let mut rest;
    if let Some(t) = s.strip_prefix('J') {
        let (d, x) = tzset_num(t, 1, 365)?;
        r.kind = RuleKind::Julian;
        r.day = d;
        rest = x;
    } else if let Some(t) = s.strip_prefix('M') {
        let (mon, x) = tzset_num(t, 1, 12)?;
        let x = x.strip_prefix('.')?;
        let (week, x) = tzset_num(x, 1, 5)?;
        let x = x.strip_prefix('.')?;
        let (day, x) = tzset_num(x, 0, 6)?;
        r.kind = RuleKind::MonthWeekDay;
        r.mon = mon;
        r.week = week;
        r.day = day;
        rest = x;
    } else {
        let (d, x) = tzset_num(s, 0, 365)?;
        r.day = d;
        rest = x;
    }
    if let Some(t) = rest.strip_prefix('/') {
        let (off, x) = tzset_offset(t)?;
        r.time = off;
        rest = x;
    } else {
        r.time = 2 * SECS_PER_HOUR;
    }
    Some((r, rest))
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in(month: i64, year: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

const DAYS_BEFORE: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];

/// Go `tzruleTime`: seconds since the start of `year` (local rule time minus the offset in
/// force before the change).
fn tzrule_time(year: i64, r: Rule, off: i64) -> i64 {
    let s = match r.kind {
        RuleKind::Julian => {
            let mut s = (r.day - 1) * SECS_PER_DAY;
            if is_leap(year) && r.day >= 60 {
                s += SECS_PER_DAY;
            }
            s
        }
        RuleKind::Doy => r.day * SECS_PER_DAY,
        RuleKind::MonthWeekDay => {
            // Zeller's congruence.
            let m1 = (r.mon + 9) % 12 + 1;
            let yy0 = if r.mon <= 2 { year - 1 } else { year };
            let yy1 = yy0 / 100;
            let yy2 = yy0 % 100;
            let mut dow = ((26 * m1 - 2) / 10 + 1 + yy2 + yy2 / 4 + yy1 / 4 - 2 * yy1) % 7;
            if dow < 0 {
                dow += 7;
            }
            // The day of the month of the first `dow` day.
            let mut d = r.day - dow;
            if d < 0 {
                d += 7;
            }
            for _ in 1..r.week {
                if d + 7 >= days_in(r.mon, year) {
                    break;
                }
                d += 7;
            }
            d += DAYS_BEFORE[(r.mon - 1) as usize];
            if is_leap(year) && r.mon > 2 {
                d += 1;
            }
            d * SECS_PER_DAY
        }
    };
    s + r.time - off
}

/// The proleptic Gregorian year and 1-based day of the year of a Unix instant (UTC).
fn year_yday(unix: i64) -> (i64, i64) {
    let z = unix.div_euclid(SECS_PER_DAY) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    let mut yday = DAYS_BEFORE[(month - 1) as usize] + (doy - (153 * mp + 2) / 5) + 1;
    // `DAYS_BEFORE` is for a common year; the day within the month is `doy - ...`.
    if is_leap(year) && month > 2 {
        yday += 1;
    }
    (year, yday)
}

/// Go `tzset`: the offset of a POSIX TZ string at `unix`; `None` when the string is invalid.
fn tzset(s: &str, unix: i64) -> Option<i32> {
    let (_, s) = tzset_name(s)?;
    let (std_off, mut s) = tzset_offset(s)?;
    // The numbers in the string are added to local time to get UTC; offsets go the other way.
    let mut std_off = -std_off;
    if s.is_empty() || s.starts_with(',') {
        return Some(std_off as i32);
    }
    let (_, r) = tzset_name(s)?;
    s = r;
    let mut dst_off;
    if s.is_empty() || s.starts_with(',') {
        dst_off = std_off + SECS_PER_HOUR;
    } else {
        let (o, r) = tzset_offset(s)?;
        dst_off = -o;
        s = r;
    }
    if s.is_empty() {
        // Default DST rules per tzcode.
        s = ",M3.2.0,M11.1.0";
    }
    // The TZ definition does not mention ';' here but tzcode accepts it.
    if !s.starts_with(',') && !s.starts_with(';') {
        return None;
    }
    let (start_rule, s) = tzset_rule(&s[1..])?;
    let s = s.strip_prefix(',')?;
    let (end_rule, s) = tzset_rule(s)?;
    if !s.is_empty() {
        return None;
    }
    let (year, yday) = year_yday(unix);
    let ysec = (yday - 1) * SECS_PER_DAY + unix % SECS_PER_DAY;
    let mut start_sec = tzrule_time(year, start_rule, std_off);
    let mut end_sec = tzrule_time(year, end_rule, dst_off);
    if end_sec < start_sec {
        // The southern hemisphere: DST wraps the new year.
        std::mem::swap(&mut start_sec, &mut end_sec);
        std::mem::swap(&mut std_off, &mut dst_off);
    }
    Some(if ysec < start_sec || ysec >= end_sec {
        std_off
    } else {
        dst_off
    } as i32)
}

/// Directories searched for a zone name (Go `platformZoneSources`).
const ZONE_SOURCES: [&str; 4] = [
    "/usr/share/zoneinfo/",
    "/usr/share/lib/zoneinfo/",
    "/usr/lib/locale/TZ/",
    "/etc/zoneinfo",
];

fn load_file(path: &Path) -> Option<Zone> {
    Zone::from_tzif(&std::fs::read(path).ok()?)
}

/// Go `initLocal` with explicit inputs: `tz` is `$TZ` (`None` when unset), `localtime` is
/// `/etc/localtime` and `sources` the zone directories. Every failure gives UTC.
pub(crate) fn load_local_with(tz: Option<&str>, localtime: &Path, sources: &[&Path]) -> Zone {
    match tz {
        None => load_file(localtime).unwrap_or_default(),
        Some(tz) => {
            let tz = tz.strip_prefix(':').unwrap_or(tz);
            if tz.starts_with('/') {
                load_file(Path::new(tz)).unwrap_or_default()
            } else if !tz.is_empty() && tz != "UTC" {
                sources
                    .iter()
                    .find_map(|dir| load_file(&dir.join(tz)))
                    .unwrap_or_default()
            } else {
                Zone::utc()
            }
        }
    }
}

/// The host zone, resolved once like Go's `time.Local`.
pub(crate) fn host_zone() -> &'static Zone {
    static ZONE: OnceLock<Zone> = OnceLock::new();
    ZONE.get_or_init(|| {
        let tz = std::env::var("TZ").ok();
        let sources: Vec<&Path> = ZONE_SOURCES.iter().map(Path::new).collect();
        load_local_with(tz.as_deref(), Path::new("/etc/localtime"), &sources)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/zoneinfo")
    }

    fn zone(rel: &str) -> Zone {
        let p = root().join(rel);
        Zone::from_tzif(&std::fs::read(&p).unwrap_or_else(|e| panic!("{p:?}: {e}")))
            .unwrap_or_else(|| panic!("{rel}: not a TZif file"))
    }

    fn parse_ymd(s: &str) -> i64 {
        let mut it = s.split('-').map(|p| p.parse::<i64>().unwrap());
        let (y, m, d) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        // days from civil
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        (era * 146_097 + doe - 719_468) * SECS_PER_DAY
    }

    /// The scan ranges of `testdata/zoneinfo/oracle/main.go`; the expected change points
    /// come from Go's own time zone code.
    fn cases() -> Vec<(String, &'static str, &'static str, &'static str)> {
        let mut v = vec![(
            "file:Europe/Moscow".to_owned(),
            "Europe/Moscow",
            "2005-01-01",
            "2016-01-01",
        )];
        for f in ["Europe/Berlin", "America/New_York", "Australia/Sydney"] {
            v.push((format!("file:{f}"), f, "2005-01-01", "2012-01-01"));
            v.push((format!("future:{f}"), f, "2036-06-01", "2042-01-01"));
        }
        v
    }

    fn synthetic_names() -> [&'static str; 9] {
        [
            "std-only",
            "us-dst",
            "quoted-name",
            "southern",
            "default-rules",
            "julian",
            "doy",
            "dst-offset",
            "bad",
        ]
    }

    fn scan(z: &Zone, from: &str, to: &str) -> Vec<(i64, i32)> {
        let mut out: Vec<(i64, i32)> = Vec::new();
        let mut t = parse_ymd(from);
        let end = parse_ymd(to);
        while t < end {
            let off = z.offset_at(t);
            if out.last().is_none_or(|&(_, o)| o != off) {
                out.push((t, off));
            }
            t += 600;
        }
        out
    }

    #[test]
    fn offsets_match_go_oracle() {
        let text = std::fs::read_to_string(root().join("expected_offsets.txt")).unwrap();
        let mut expected: HashMap<String, Vec<(i64, i32)>> = HashMap::new();
        for line in text.lines() {
            let mut p = line.split(' ');
            let name = p.next().unwrap().to_owned();
            let t = p.next().unwrap().parse().unwrap();
            let o = p.next().unwrap().parse().unwrap();
            expected.entry(name).or_default().push((t, o));
        }
        let mut checked = 0;
        for (name, file, from, to) in cases() {
            let got = scan(&zone(file), from, to);
            assert_eq!(&got, &expected[&name], "{name}");
            checked += 1;
        }
        for n in synthetic_names() {
            let got = scan(
                &zone(&format!("synthetic/{n}.tzif")),
                "2040-01-01",
                "2042-01-01",
            );
            assert_eq!(&got, &expected[&format!("syn:{n}")], "syn:{n}");
            checked += 1;
        }
        assert_eq!(checked, expected.len());
    }

    #[test]
    fn moscow_offsets_at_known_instants() {
        let z = zone("Europe/Moscow");
        assert_eq!(z.offset_at(parse_ymd("2010-07-01")), 4 * 3600); // MSD
        assert_eq!(z.offset_at(parse_ymd("2012-01-01")), 4 * 3600); // permanent +4
        assert_eq!(z.offset_at(parse_ymd("2020-01-01")), 3 * 3600);
        assert_eq!(z.offset_at(parse_ymd("2040-01-01")), 3 * 3600); // the footer
    }

    #[test]
    fn utc_and_garbage() {
        assert_eq!(Zone::utc().offset_at(1_700_000_000), 0);
        assert!(Zone::from_tzif(b"").is_none());
        assert!(Zone::from_tzif(b"not a zone file at all").is_none());
        let mut data = std::fs::read(root().join("Europe/Berlin")).unwrap();
        data.truncate(60);
        assert!(Zone::from_tzif(&data).is_none());
    }

    #[test]
    fn tz_env_handling_like_go() {
        let r = root();
        let none = r.join("missing");
        let berlin = r.join("Europe/Berlin");
        let moscow = r.join("Europe/Moscow");
        let summer = parse_ymd("2026-07-01");
        let off = |z: Zone| z.offset_at(summer);
        let sources = [r.as_path()];
        // Unset: /etc/localtime.
        assert_eq!(off(load_local_with(None, &berlin, &sources)), 7200);
        assert_eq!(
            off(load_local_with(None, &none, &sources)),
            0,
            "missing -> UTC"
        );
        // Empty: UTC even when /etc/localtime exists.
        assert_eq!(off(load_local_with(Some(""), &berlin, &sources)), 0);
        // A name under the zone sources, with and without the colon.
        assert_eq!(
            off(load_local_with(Some("Europe/Moscow"), &berlin, &sources)),
            10800
        );
        assert_eq!(
            off(load_local_with(Some(":Europe/Moscow"), &berlin, &sources)),
            10800
        );
        // An absolute path.
        let abs = moscow.to_str().unwrap();
        assert_eq!(off(load_local_with(Some(abs), &berlin, &sources)), 10800);
        assert_eq!(
            off(load_local_with(Some(&format!(":{abs}")), &berlin, &sources)),
            10800
        );
        // UTC and unknown names are UTC.
        assert_eq!(off(load_local_with(Some("UTC"), &berlin, &sources)), 0);
        assert_eq!(
            off(load_local_with(Some("Nowhere/Land"), &berlin, &sources)),
            0
        );
        assert_eq!(
            off(load_local_with(Some("/no/such/file"), &berlin, &sources)),
            0
        );
    }

    #[test]
    fn posix_string_parsing_edge_cases() {
        // Go tzsetName: a name shorter than 3 letters is invalid.
        assert_eq!(tzset("AB3", 0), None);
        assert_eq!(tzset("ABC3", 0), Some(-3 * 3600));
        assert_eq!(tzset("<+03>-3", 0), Some(3 * 3600));
        assert_eq!(tzset("ABC-3:30:15", 0), Some(3 * 3600 + 30 * 60 + 15));
        // Trailing garbage after the rules is invalid.
        assert_eq!(tzset("EST5EDT,M3.2.0,M11.1.0,x", 0), None);
        assert_eq!(tzset("EST5EDT,M13.2.0,M11.1.0", 0), None);
    }
}
