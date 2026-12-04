//! Robustness: record parsing and frame decoding must never panic on
//! truncated input (a short read from the network is routine, a panic would
//! take the session task down).

use super::{Catalog, Record, parse_any, records};
use crate::testutil::fixture;
use crate::wire::{Direction, Error, FLAG_PLAIN, Frame, KIND_REQUEST, Keys};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

/// Whole-payload prefixes: fixtures above this size are swept with [`BIG_STEP`]
/// instead of byte by byte. The brief's threshold is 64 KiB (`FULL_LIMIT`, used
/// by the `--ignored` full sweep); the default run uses a lower one because the
/// sweep is quadratic and byte-by-byte over the 64 KiB-class fixtures takes
/// minutes in a debug build. Record bodies are always swept byte by byte.
const FULL_LIMIT: usize = 64 * 1024;
const DEFAULT_LIMIT: usize = 4 * 1024;
const BIG_STEP: usize = 97;

/// All `*.hex` / `*.hex.gz` fixtures of the Go records tree, as `records/testdata/<name>`.
fn hex_fixtures() -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../native/records/testdata");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".hex") || n.ends_with(".hex.gz"))
        .map(|n| format!("records/testdata/{n}"))
        .collect();
    names.sort();
    assert!(names.len() > 40, "only {} hex fixtures found", names.len());
    names
}

/// Runs `f`, reporting a panic as `Err(message)`.
fn guarded(f: impl FnOnce()) -> Result<(), String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|p| {
        p.downcast_ref::<String>()
            .cloned()
            .or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_else(|| "non-string panic".to_owned())
    })
}

/// Splits `data` and parses every record; `Err` on any panic.
fn split_and_parse(data: &[u8], cat: Option<&Catalog>) -> Result<(), String> {
    guarded(|| {
        let (recs, _err) = records(data);
        for Record { tag, body } in &recs {
            let _ = parse_any(*tag, body, cat);
        }
    })
}

/// Runs `sweep` with the default panic hook silenced, so a failing sweep
/// reports concise lines instead of one backtrace per prefix.
fn quiet<T>(sweep: impl FnOnce() -> T) -> T {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let out = sweep();
    std::panic::set_hook(hook);
    out
}

#[test]
fn records_never_panic_on_truncated_input() {
    sweep_records(DEFAULT_LIMIT);
}

/// Every prefix of every fixture up to 64 KiB (minutes in debug):
/// `cargo test --release robust -- --ignored`.
#[test]
#[ignore = "slow: quadratic full prefix sweep"]
fn records_never_panic_on_truncated_input_full() {
    sweep_records(FULL_LIMIT);
}

#[test]
fn guarded_reports_a_panic() {
    let r = quiet(|| guarded(|| panic!("boom")));
    assert_eq!(r, Err("boom".to_owned()));
}

fn sweep_records(limit: usize) {
    // A catalog makes the event builders resolve securities, widening coverage.
    let cat = crate::records::catalog::load_catalog("main1-demo.hex.gz");
    let mut failures = Vec::new();
    let mut runs = 0usize;
    quiet(|| {
        for name in hex_fixtures() {
            let data = fixture(&name);
            let step = if data.len() > limit { BIG_STEP } else { 1 };
            // Prefixes of the whole payload (splitter + parsers on what it yields).
            let mut n = 0;
            loop {
                let end = n.min(data.len());
                runs += 1;
                if let Err(m) = split_and_parse(&data[..end], Some(&cat)) {
                    failures.push(format!("{name}: payload prefix {end}: {m}"));
                }
                if end == data.len() {
                    break;
                }
                n += step;
            }
            // Non-prefix truncation: every prefix of each record body the full
            // fixture yields, fed straight to the parser of its tag.
            let (recs, _) = records(&data);
            for Record { tag, body } in &recs {
                let step = if body.len() > FULL_LIMIT { BIG_STEP } else { 1 };
                let mut n = 0;
                loop {
                    let end = n.min(body.len());
                    runs += 1;
                    for c in [None, Some(&cat)] {
                        if let Err(m) = guarded(|| {
                            let _ = parse_any(*tag, &body[..end], c);
                        }) {
                            failures.push(format!(
                                "{name}: tag {tag:#04x} body prefix {end}/{}: {m}",
                                body.len()
                            ));
                        }
                    }
                    if end == body.len() {
                        break;
                    }
                    n += step;
                }
            }
        }
    });
    failures.sort();
    failures.dedup();
    assert!(
        failures.is_empty(),
        "{} panics in {runs} sweeps:\n{}",
        failures.len(),
        failures
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Real captured frames (rust/src/wire/tests.rs): requests and a server reply.
fn captured_frames() -> Vec<(Direction, Vec<u8>)> {
    let h = |s: &str| hex::decode(s).unwrap();
    let mut v = vec![
        (
            Direction::ClientToServer,
            h("e920e526b0d5603b9021ab352b9268fca36d964c861698e8f82e56"),
        ),
        (
            Direction::ClientToServer,
            h("e920e5233082ba419021ab352b9268e9a77f8341881090e7b990ff530c8d"),
        ),
        (
            Direction::ClientToServer,
            h("e920e53e108c5c5b9021ab352b9268e9e6c12a"),
        ),
        (
            Direction::ServerToClient,
            h("d7c6c64985ed4716d5cfc74138835a3ee034"),
        ),
    ];
    // Frames carrying real record payloads, both encodings.
    let keys = Keys::default_keys();
    for name in [
        "records/testdata/order-new-inject.hex",
        "records/testdata/quotation-live.hex",
    ] {
        for flags in [KIND_REQUEST, KIND_REQUEST | FLAG_PLAIN] {
            let f = Frame {
                flags,
                typ: 1,
                payload: fixture(name),
            };
            for dir in [Direction::ClientToServer, Direction::ServerToClient] {
                if let Ok(raw) = keys.encode(dir, &f) {
                    v.push((dir, raw));
                }
            }
        }
    }
    v
}

#[test]
fn decode_never_panics_on_truncated_frame() {
    let keys = Keys::default_keys();
    let mut failures = Vec::new();
    quiet(|| {
        for (i, (dir, raw)) in captured_frames().into_iter().enumerate() {
            // The whole frame must decode (guards against vacuous vectors).
            let (_, used) = keys
                .decode_bytes(dir, &raw)
                .unwrap_or_else(|e| panic!("frame {i}: full frame must decode: {e}"));
            assert_eq!(used, raw.len(), "frame {i}");
            for end in 0..raw.len() {
                match catch_unwind(AssertUnwindSafe(|| keys.decode_bytes(dir, &raw[..end]))) {
                    Err(_) => failures.push(format!("frame {i}: prefix {end}: panic")),
                    Ok(Ok(_)) => failures.push(format!("frame {i}: prefix {end}: decoded")),
                    Ok(Err(Error::Truncated)) => {}
                    // An empty prefix is a close at a frame boundary.
                    Ok(Err(Error::Eof)) if end == 0 => {}
                    Ok(Err(e)) => failures.push(format!("frame {i}: prefix {end}: {e}")),
                }
            }
        }
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
