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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_real_fixtures() {
        assert!(!fixture("records/testdata/order-new-inject.hex").is_empty());
        assert!(!fixture_text("records/testdata/alltrades-dll1.xml").is_empty());
    }
}
