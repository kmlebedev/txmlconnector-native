//! Golden parity of the record splitter with Go: `native/rustgolden_test.go` writes
//! `rust/testdata/golden/records/<fixture>.json` from `records.Records` for every fixture that
//! starts with an RQ_MAIN payload; this test replays the same fixtures through [`records`].
//! The test lives inside the crate because the splitter is private.
//!
//! Anonymisation (AGENTS.md, same rule as the Go generator): every client code, login and
//! union read from the R_CLN_NEW records of an input is replaced, wherever its bytes occur in
//! that input, by `TESTCLIEN` / `TESTLOGIN` / `TESTUNION` cut or padded with `X` to the
//! original length. The values are discovered at run time; tests never print them.

use encoding_rs::WINDOWS_1251;
use serde_json::{Value, json};

use super::{RecordsError, TAG_CLIENT_NEW, parse_client_new, records};

const GOLDEN_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/golden/records");
const FIXTURE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../native/records/testdata");
const GOLDEN_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/golden");

const PLACEHOLDERS: [(&str, &str); 3] = [
    ("code", "TESTCLIEN"),
    ("login", "TESTLOGIN"),
    ("union", "TESTUNION"),
];

/// `base` cut or padded with `X` to `n` bytes.
fn placeholder(base: &str, n: usize) -> Vec<u8> {
    let mut v = base.as_bytes().to_vec();
    v.resize(n, b'X');
    v
}

fn is_placeholder(v: &[u8], base: &str) -> bool {
    v.is_empty() || v == placeholder(base, v.len()).as_slice()
}

/// The raw bytes of the code, login and union of every R_CLN_NEW record of `p`, with the
/// placeholder base of each field.
fn client_values(p: &[u8]) -> Vec<(&'static str, &'static str, Vec<u8>)> {
    let mut out = Vec::new();
    for r in records(p).0 {
        if r.tag != TAG_CLIENT_NEW {
            continue;
        }
        let Ok(c) = parse_client_new(&r.body) else {
            continue;
        };
        for ((field, base), value) in PLACEHOLDERS.iter().zip([&c.code, &c.login, &c.union]) {
            let (raw, _, lossy) = WINDOWS_1251.encode(value);
            assert!(
                !lossy,
                "R_CLN_NEW {field} does not round-trip through cp1251"
            );
            if !raw.is_empty() {
                out.push((*field, *base, raw.into_owned()));
            }
        }
    }
    out
}

fn replace_all(p: &mut [u8], from: &[u8], to: &[u8]) {
    assert_eq!(from.len(), to.len());
    let mut i = 0;
    while i + from.len() <= p.len() {
        if &p[i..i + from.len()] == from {
            p[i..i + from.len()].copy_from_slice(to);
            i += from.len();
        } else {
            i += 1;
        }
    }
}

/// The Go `rustGoldenAnonymise`.
pub(crate) fn anonymise(p: &[u8]) -> Vec<u8> {
    let mut out = p.to_vec();
    for (_, base, value) in client_values(p) {
        let ph = placeholder(base, value.len());
        if ph != value {
            replace_all(&mut out, &value, &ph);
        }
    }
    out
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// Every file under `rust/testdata/golden`, recursively.
fn golden_files() -> Vec<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(std::path::Path::new(GOLDEN_ROOT), &mut out);
    out.sort();
    out
}

/// Hex fixtures of the Go tree that may carry R_CLN_NEW records.
fn source_fixtures() -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(FIXTURE_DIR)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".hex") || n.ends_with(".hex.gz"))
        .map(|n| format!("records/testdata/{n}"))
        .collect();
    out.push("testdata/snapshot-tail-live.hex".into());
    out.sort();
    out
}

/// The Go error shape: `*UnknownRecordError` is `{"tag", "offset"}`, any other error is
/// `{"message": err.Error()}`.
fn error_json(err: Option<RecordsError>) -> Value {
    match err {
        None => Value::Null,
        Some(RecordsError::Unknown {
            tag,
            offset,
            detail,
            ..
        }) if detail.is_empty() => json!({"tag": tag, "offset": offset}),
        Some(e) => json!({"message": e.to_string()}),
    }
}

#[test]
fn records_split_matches_go() {
    let mut names: Vec<String> = std::fs::read_dir(GOLDEN_DIR)
        .unwrap_or_else(|e| panic!("{GOLDEN_DIR}: {e} (run make rust-golden)"))
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".json"))
        .collect();
    names.sort();
    assert!(!names.is_empty(), "no record goldens in {GOLDEN_DIR}");
    for name in names {
        let base = name.trim_end_matches(".json");
        let rel = [".hex", ".hex.gz"]
            .iter()
            .map(|ext| format!("records/testdata/{base}{ext}"))
            .find(|rel| std::path::Path::new(&format!("{FIXTURE_DIR}/../../{rel}")).exists())
            .unwrap_or_else(|| panic!("{name}: no fixture {base}.hex(.gz) in {FIXTURE_DIR}"));
        let golden: Value = serde_json::from_slice(
            &std::fs::read(format!("{GOLDEN_DIR}/{name}")).expect("read golden"),
        )
        .expect("golden json");
        let (recs, err) = records(&anonymise(&crate::testutil::fixture(&rel)));
        let got = json!({
            "records": recs
                .iter()
                .map(|r| json!({"tag": r.tag, "body": hex::encode(&r.body)}))
                .collect::<Vec<_>>(),
            "error": error_json(err),
        });
        if got != golden {
            let (g, w) = (&got["records"], &golden["records"]);
            let n = g.as_array().map_or(0, Vec::len);
            let m = w.as_array().map_or(0, Vec::len);
            let first = (0..n.min(m)).find(|&i| g[i] != w[i]);
            panic!(
                "{name}: split differs from Go: records {n} vs {m}, first differing index {first:?}\n\
                 rust error {}\n  go error {}",
                got["error"], golden["error"]
            );
        }
    }
}

/// No client code, login or union of a source fixture's R_CLN_NEW records (other than the
/// placeholders) appears anywhere under `rust/testdata/golden`, raw or hex-encoded.
#[test]
fn goldens_hold_no_source_client_values() {
    let mut values = Vec::new();
    for rel in source_fixtures() {
        for (field, base, value) in client_values(&crate::testutil::fixture(&rel)) {
            // Too short to search for without false hits.
            if value.len() >= 4 && !is_placeholder(&value, base) {
                values.push((field, value));
            }
        }
    }
    assert!(
        !values.is_empty(),
        "the source fixtures should hold non-placeholder client values (e07-tail-live)"
    );
    for path in golden_files() {
        let data = std::fs::read(&path).unwrap();
        for (field, value) in &values {
            let lower = hex::encode(value);
            let upper = lower.to_uppercase();
            for needle in [value.as_slice(), lower.as_bytes(), upper.as_bytes()] {
                // The value itself is never printed.
                assert!(
                    !contains(&data, needle),
                    "{} contains a source R_CLN_NEW {field} value",
                    path.display()
                );
            }
        }
    }
}

/// Client-identifying fields of the goldens hold only placeholders: `Client`, `Login`,
/// `Union` strings and `ClientAccount.ID` of the event goldens, and the code, login and union
/// of every R_CLN_NEW body of the record goldens and inputs.
#[test]
fn goldens_client_fields_are_placeholders() {
    fn walk(v: &Value, parent: &str, file: &str) {
        match v {
            Value::Object(o) => {
                for (k, x) in o {
                    let base = match (parent, k.to_lowercase().replace('_', "").as_str()) {
                        (_, "client") | ("ClientAccount", "id") => Some("TESTCLIEN"),
                        (_, "login") => Some("TESTLOGIN"),
                        (_, "union") => Some("TESTUNION"),
                        _ => None,
                    };
                    if let (Some(base), Value::String(s)) = (base, x) {
                        assert!(
                            is_placeholder(s.as_bytes(), base),
                            "{file}: {parent}.{k} is not a placeholder"
                        );
                    }
                    walk(x, k, file);
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, parent, file)),
            _ => {}
        }
    }
    let mut checked = 0;
    for path in golden_files() {
        let file = path.display().to_string();
        let data = std::fs::read(&path).unwrap();
        let payloads: Vec<Vec<u8>> = if file.ends_with(".hex") {
            let text: Vec<u8> = data
                .into_iter()
                .filter(|b| !b.is_ascii_whitespace())
                .collect();
            vec![hex::decode(text).expect("hex input")]
        } else {
            let v: Value = serde_json::from_slice(&data).expect("golden json");
            walk(&v, "", &file);
            v["records"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| r["tag"] == TAG_CLIENT_NEW)
                .map(|r| {
                    let body = hex::decode(r["body"].as_str().unwrap()).unwrap();
                    let mut rec = vec![TAG_CLIENT_NEW, (body.len() >> 8) as u8, body.len() as u8];
                    rec.extend(body);
                    rec
                })
                .collect()
        };
        for p in payloads {
            for (field, base, value) in client_values(&p) {
                checked += 1;
                assert!(
                    is_placeholder(&value, base),
                    "{file}: R_CLN_NEW {field} is not a placeholder"
                );
            }
        }
    }
    assert!(checked > 0, "no R_CLN_NEW record found in the goldens");
}
