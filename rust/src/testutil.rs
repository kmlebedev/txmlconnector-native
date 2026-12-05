//! Test helpers: loading the shared Go fixtures from `../native/**/testdata`.

use std::io::Read;

/// Root of the Go `native/` tree, relative to this crate.
const NATIVE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../native/");

fn read_raw(rel: &str) -> Vec<u8> {
    let path = format!("{NATIVE_DIR}{rel}");
    let raw = std::fs::read(&path).unwrap_or_else(|e| panic!("fixture {path}: {e}"));
    if rel.ends_with(".gz") {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(raw.as_slice())
            .read_to_end(&mut out)
            .unwrap_or_else(|e| panic!("gunzip {path}: {e}"));
        out
    } else {
        raw
    }
}

/// Reads a hex fixture (optionally `.gz`), stripping all ASCII whitespace before decoding.
pub(crate) fn fixture(rel: &str) -> Vec<u8> {
    let text: Vec<u8> = read_raw(rel)
        .into_iter()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    hex::decode(&text).unwrap_or_else(|e| panic!("hex fixture {rel}: {e}"))
}

/// Reads a text fixture (`.xml` or `.xml.gz`).
pub(crate) fn fixture_text(rel: &str) -> String {
    String::from_utf8(read_raw(rel)).unwrap_or_else(|e| panic!("text fixture {rel}: {e}"))
}

/// Text of the first `<tag>...</tag>` element of `s` (DLL XML fixtures).
pub(crate) fn xml_tag<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let start = s.find(&open)? + open.len();
    let end = s[start..].find(&format!("</{tag}>"))? + start;
    Some(&s[start..end])
}

/// Value of the first `name="..."` attribute of `s` (DLL XML fixtures); the
/// name must start the text or follow a space.
pub(crate) fn xml_attr<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("{name}=\"");
    let mut from = 0;
    while let Some(i) = s[from..].find(&open) {
        let at = from + i;
        if at == 0 || s.as_bytes()[at - 1] == b' ' {
            let start = at + open.len();
            let end = s[start..].find('"')? + start;
            return Some(&s[start..end]);
        }
        from = at + 1;
    }
    None
}

/// Normalises numeric text: the fraction loses its trailing zeros, so the
/// DLL's fixed-point text (`3.00`) and a `Decimal` (`3.0`) compare equal.
pub(crate) fn norm_num(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s.to_owned()
    }
}

/// [`norm_num`] of a decimal's DLL text.
pub(crate) fn dec_norm(d: crate::model::Decimal) -> String {
    norm_num(&d.to_string())
}

/// Formats an instant as the DLL `dd.mm.yyyy hh:mm:ss` text.
pub(crate) fn dmy_hms(t: crate::model::Timestamp) -> String {
    let (y, mo, d, h, mi, s, _) = t.civil();
    format!("{d:02}.{mo:02}.{y:04} {h:02}:{mi:02}:{s:02}")
}

/// Asserts that an optional decimal matches the optional `<tag>` of `xml`.
pub(crate) fn assert_dec(xml: &str, tag: &str, got: Option<crate::model::Decimal>) {
    match (xml_tag(xml, tag), got) {
        (Some(t), Some(d)) => assert_eq!(dec_norm(d), norm_num(t), "<{tag}> in {xml}"),
        (None, None) => {}
        (t, d) => panic!("<{tag}>: xml {t:?} vs typed {d:?} in {xml}"),
    }
}

/// Asserts that an optional integer matches the optional `<tag>` of `xml`.
pub(crate) fn assert_int(xml: &str, tag: &str, got: Option<i64>) {
    match (xml_tag(xml, tag), got) {
        (Some(t), Some(v)) => assert_eq!(v.to_string(), t, "<{tag}> in {xml}"),
        (None, None) => {}
        (t, v) => panic!("<{tag}>: xml {t:?} vs typed {v:?} in {xml}"),
    }
}

/// Asserts that an optional string matches the optional `<tag>` of `xml`.
pub(crate) fn assert_str(xml: &str, tag: &str, got: Option<&str>) {
    assert_eq!(xml_tag(xml, tag), got, "<{tag}> in {xml}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_real_fixtures() {
        assert!(!fixture("records/testdata/order-new-inject.hex").is_empty());
        assert!(!fixture_text("records/testdata/alltrades-dll1.xml").is_empty());
    }
}
