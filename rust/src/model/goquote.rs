//! Ports of Go `strconv.Quote` and `strconv.ParseInt(s, 10, 64)` so that error texts equal Go's.

use super::go_print_table::NOT_PRINTABLE;

/// Go `strconv.IsPrint` (Go 1.27 tables, see `go_print_table.rs`).
fn is_print(c: char) -> bool {
    let c = c as u32;
    if c < 0x80 {
        return (0x20..0x7f).contains(&c);
    }
    NOT_PRINTABLE
        .binary_search_by(|&(lo, hi)| {
            if c < lo {
                std::cmp::Ordering::Greater
            } else if c > hi {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_err()
}

/// Go `strconv.Quote`.
pub(crate) fn go_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if is_print(c) => out.push(c),
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{b}' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c if (c as u32) < 0x10000 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push('"');
    out
}

/// `strconv.ParseUint(s, 10, 64)`: `Err(true)` is a range error, `Err(false)` a syntax error.
/// Overflow is reported as soon as it happens, even if junk follows.
fn parse_uint(s: &str) -> Result<u64, bool> {
    if s.is_empty() {
        return Err(false);
    }
    let mut n: u64 = 0;
    for c in s.bytes() {
        if !c.is_ascii_digit() {
            return Err(false);
        }
        let d = u64::from(c - b'0');
        match n.checked_mul(10).and_then(|v| v.checked_add(d)) {
            Some(v) => n = v,
            None => return Err(true),
        }
    }
    Ok(n)
}

/// `strconv.ParseInt(s, 10, 64)` with Go's error text (`strconv.ParseInt: parsing "x":
/// invalid syntax` or `value out of range`).
pub(crate) fn go_parse_int(s: &str) -> Result<i64, String> {
    let err = |range: bool| {
        let why = if range {
            "value out of range"
        } else {
            "invalid syntax"
        };
        format!("strconv.ParseInt: parsing {}: {why}", go_quote(s))
    };
    if s.is_empty() {
        return Err(err(false));
    }
    let (neg, digits) = match s.as_bytes()[0] {
        b'+' => (false, &s[1..]),
        b'-' => (true, &s[1..]),
        _ => (false, s),
    };
    let un = match parse_uint(digits) {
        Ok(v) => v,
        Err(range) => return Err(err(range)),
    };
    const CUTOFF: u64 = 1 << 63;
    if !neg && un >= CUTOFF || neg && un > CUTOFF {
        return Err(err(true));
    }
    Ok(if neg {
        (un as i64).wrapping_neg()
    } else {
        un as i64
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Vectors from Go 1.27 (`strconv.ParseInt(s, 10, 64)` error texts).
    #[test]
    fn parse_int_matches_go() {
        let want = |s: &str| go_parse_int(s).unwrap_err();
        let syn = |q: &str| format!("strconv.ParseInt: parsing {q}: invalid syntax");
        let rng = |q: &str| format!("strconv.ParseInt: parsing {q}: value out of range");
        assert_eq!(
            want("9223372036854775808x"),
            syn("\"9223372036854775808x\"")
        );
        assert_eq!(
            want("-9223372036854775809x"),
            syn("\"-9223372036854775809x\"")
        );
        assert_eq!(want("9223372036854775808"), rng("\"9223372036854775808\""));
        assert_eq!(
            want("-9223372036854775809"),
            rng("\"-9223372036854775809\"")
        );
        assert_eq!(
            want("18446744073709551616x"),
            rng("\"18446744073709551616x\"")
        );
        assert_eq!(
            want("99999999999999999999x"),
            rng("\"99999999999999999999x\"")
        );
        assert_eq!(
            want("9999999999999999999x"),
            syn("\"9999999999999999999x\"")
        );
        assert_eq!(want(""), syn("\"\""));
        assert_eq!(want("+"), syn("\"+\""));
        assert_eq!(want("-"), syn("\"-\""));
        assert_eq!(want("--1"), syn("\"--1\""));
        assert_eq!(want("1_0"), syn("\"1_0\""));
        assert_eq!(want("0x10"), syn("\"0x10\""));
        assert_eq!(go_parse_int("-9223372036854775808"), Ok(i64::MIN));
        assert_eq!(go_parse_int("9223372036854775807"), Ok(i64::MAX));
        assert_eq!(go_parse_int("+5"), Ok(5));
        assert_eq!(go_parse_int("-0"), Ok(0));
    }

    // Go quotes with its own IsPrint tables.
    #[test]
    fn quote_matches_go() {
        assert_eq!(go_quote("a\u{7f}\u{0}\u{1f}"), "\"a\\x7f\\x00\\x1f\"");
        assert_eq!(
            go_quote("\u{a0}\u{ad}\u{200b}\u{e000}\u{378}"),
            "\"\\u00a0\\u00ad\\u200b\\ue000\\u0378\""
        );
        assert_eq!(go_quote("é\u{fffd}\"\\ \t"), "\"é\u{fffd}\\\"\\\\ \\t\"");
        assert_eq!(
            go_quote("\u{10ffff}\u{e0001}"),
            "\"\\U0010ffff\\U000e0001\""
        );
        assert_eq!(go_quote("\u{1F600}"), "\"\u{1F600}\"");
    }
}
