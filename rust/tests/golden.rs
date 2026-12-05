//! Golden parity with the Go client. `native/rustgolden_test.go` replays every scenario
//! through Go `native.Client` + `testserver` and writes `rust/testdata/golden/<scenario>.json`
//! (`make rust-golden`); this test replays the same inputs through [`Client`] and compares the
//! load events and the batches of `run`.
//!
//! The Go stop rule is reproduced: `run` stops at the first handler call after the call that
//! saw every queued main served (`pending_main() == 0`), and only non-empty batches are kept on
//! both sides. The number of batches is therefore part of the comparison (including scenarios
//! that legitimately deliver no events).
//!
//! Normalisation, applied to both sides before comparing:
//! - object keys are lowercased and `_` is removed (`SecCode` / `sec_code` -> `seccode`);
//!   Two keys of one object that normalise to the same name are reported as a difference;
//! - `null` equals `[]`: Go marshals a nil slice as `null`, a Rust `Vec` is always an array.
//!   `null` is NOT equal to `{}`: in the event model a Go `null` object is a nil pointer to a
//!   struct (Rust `None`), and the only Go maps (`MarginTemplate`) are excluded, so an empty
//!   object against `null` is a real difference (`Some(default)` against nil);
//! - `""` equals `null` only under the keys `payload` and `rawtail` (controller ruling R7):
//!   these are the Go `[]byte` fields of the event model (`UnknownRecord.Payload`,
//!   `model/portfolio.go` `RawTail`); Go marshals a nil `[]byte` as `null`, the Rust model holds
//!   `Vec<u8>` and always serializes base64 text. Elsewhere `""` against `null` is a difference
//!   (for example an `Option<String>` `Some("")` against a Go nil `*string`);
//! - numbers compare as `i128` when both are integers, otherwise as `f64` bit for bit (Go
//!   writes an integral `float64` without a fraction, serde_json writes `5.0`).
//!
//! Excluded from the golden (ruling R7): `MarginTemplate`, whose struct-keyed maps Go's
//! `json.Marshal` cannot encode; it is not an event, so no scenario reaches it.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use txmlconnector_native::model::{Event, Symbol};
use txmlconnector_native::testserver::Server;
use txmlconnector_native::{Client, ClientConfig, RunOptions, Subscription};

use common::{TEST_LOGIN, TEST_PASSWORD, fixture};

const GOLDEN_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/golden");
const TIMEOUT: Duration = Duration::from_secs(10);

fn events_json(events: &[Event]) -> Vec<Value> {
    events
        .iter()
        .map(|e| serde_json::to_value(e).expect("serialize event"))
        .collect()
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array()
        .expect("array")
        .iter()
        .map(|s| s.as_str().expect("string").to_owned())
        .collect()
}

/// The load events and the non-empty batches of one scenario, replayed through the Rust client.
async fn replay(golden: &Value) -> (Vec<Value>, Vec<Vec<Value>>) {
    let mut srv = Server::new();
    srv.startup = fixture(golden["startup"].as_str().unwrap());
    srv.snapshot = fixture(golden["snapshot"].as_str().unwrap());
    let srv = Arc::new(srv);

    let load = Arc::new(Mutex::new(Vec::new()));
    let mut cfg = ClientConfig::default();
    cfg.address = "testserver:0".into();
    cfg.login = TEST_LOGIN.into();
    cfg.password = TEST_PASSWORD.into();
    cfg.dial = Some(srv.dialer());
    let sink = Arc::clone(&load);
    cfg.on_load_event = Some(Arc::new(move |events: &[Event]| {
        sink.lock().unwrap().extend(events_json(events));
    }));
    let c = Client::dial(cfg).await.expect("dial");

    let subscribe: Vec<Symbol> = golden["subscribe"]
        .as_array()
        .expect("subscribe")
        .iter()
        .map(|s| {
            Symbol::new(
                s["Board"].as_str().expect("Board"),
                s["SecCode"].as_str().expect("SecCode"),
            )
        })
        .collect();
    if !subscribe.is_empty() {
        let mut sub = Subscription::new();
        sub.all_trades = subscribe;
        c.subscribe(&sub).await.expect("subscribe");
    }
    for m in str_list(&golden["mains"]) {
        srv.queue_main(fixture(&m));
    }

    let batches = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&batches);
    let probe = Arc::clone(&srv);
    let mut served = false;
    let mut done = false;
    let res = tokio::time::timeout(
        TIMEOUT,
        c.run(
            RunOptions::with_rq_delay(Duration::from_millis(10)),
            |events| {
                if !events.is_empty() {
                    sink.lock().unwrap().push(events_json(&events));
                }
                if served {
                    done = true;
                    return Err("golden: done".into());
                }
                served = probe.pending_main() == 0;
                Ok(())
            },
        ),
    )
    .await;
    let res = res.expect("run timed out");
    assert!(done && res.is_err(), "run stopped early: {res:?}");
    let _ = c.close().await;
    assert!(srv.errors().is_empty(), "testserver: {:?}", srv.errors());
    let load = std::mem::take(&mut *load.lock().unwrap());
    let batches = std::mem::take(&mut *batches.lock().unwrap());
    (load, batches)
}

fn norm_key(k: &str) -> String {
    k.chars()
        .filter(|&c| c != '_')
        .flat_map(char::to_lowercase)
        .collect()
}

/// `null` or an empty array (a Go nil slice against a Rust empty `Vec`).
fn is_nil_slice(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

/// The normalised keys of the Go `[]byte` fields (ruling R7).
const BYTES_KEYS: [&str; 2] = ["payload", "rawtail"];

/// Normalises the keys of an object; two keys with the same normalised name are reported.
fn norm_object<'a>(
    path: &str,
    side: &str,
    o: &'a serde_json::Map<String, Value>,
    out: &mut Vec<String>,
) -> std::collections::BTreeMap<String, &'a Value> {
    let mut m = std::collections::BTreeMap::new();
    for (k, v) in o {
        if m.insert(norm_key(k), v).is_some() {
            out.push(format!(
                "{path}: {side} key {k:?} collides after normalisation"
            ));
        }
    }
    m
}

/// Compares `go` and `rust` after the normalisation of the module docs; every difference is
/// pushed as `path: go=<..> rust=<..>`.
/// `key` is the normalised key that holds the values (empty for array items and the root).
fn diff(path: &str, key: &str, go: &Value, rust: &Value, out: &mut Vec<String>) {
    let mut push = || out.push(format!("{path}: go={go} rust={rust}"));
    match (go, rust) {
        _ if is_nil_slice(go) && is_nil_slice(rust) => {}
        (Value::Null, Value::String(s)) | (Value::String(s), Value::Null)
            if s.is_empty() && BYTES_KEYS.contains(&key) => {}
        (Value::Number(a), Value::Number(b)) => {
            let int = |n: &serde_json::Number| {
                n.as_i64()
                    .map(i128::from)
                    .or_else(|| n.as_u64().map(i128::from))
            };
            let equal = match (int(a), int(b)) {
                (Some(x), Some(y)) => x == y,
                _ => match (a.as_f64(), b.as_f64()) {
                    (Some(x), Some(y)) => x.to_bits() == y.to_bits(),
                    _ => false,
                },
            };
            if !equal {
                push();
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                out.push(format!("{path}: length go={} rust={}", a.len(), b.len()));
            }
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                diff(&format!("{path}[{i}]"), "", x, y, out);
            }
        }
        (Value::Object(a), Value::Object(b)) => {
            let a = norm_object(path, "go", a, out);
            let b = norm_object(path, "rust", b, out);
            for (k, x) in &a {
                match b.get(k) {
                    Some(y) => diff(&format!("{path}.{k}"), k, x, y, out),
                    None => out.push(format!("{path}.{k}: only in go ({x})")),
                }
            }
            for (k, y) in &b {
                if !a.contains_key(k) {
                    out.push(format!("{path}.{k}: only in rust ({y})"));
                }
            }
        }
        _ if go != rust => push(),
        _ => {}
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn golden_parity_with_go() {
    let mut names: Vec<String> = std::fs::read_dir(GOLDEN_DIR)
        .unwrap_or_else(|e| panic!("{GOLDEN_DIR}: {e} (run make rust-golden)"))
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".json"))
        .collect();
    names.sort();
    assert!(!names.is_empty(), "no goldens in {GOLDEN_DIR}");
    let mut failures = Vec::new();
    for name in &names {
        let golden: Value = serde_json::from_slice(
            &std::fs::read(format!("{GOLDEN_DIR}/{name}")).expect("read golden"),
        )
        .expect("golden json");
        let (load, batches) = replay(&golden).await;
        let mut out = Vec::new();
        diff("load", "", &golden["load"], &Value::from(load), &mut out);
        let batches: Vec<Value> = batches.into_iter().map(Value::from).collect();
        diff(
            "batches",
            "",
            &golden["batches"],
            &Value::from(batches),
            &mut out,
        );
        if !out.is_empty() {
            let shown: Vec<&String> = out.iter().take(20).collect();
            failures.push(format!(
                "{name}: {} difference(s)\n  {}",
                out.len(),
                shown
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join("\n  ")
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Self-test of the comparator rules.
#[test]
fn comparator_rules() {
    use serde_json::json;
    let check = |go: Value, rust: Value| {
        let mut out = Vec::new();
        diff("x", "", &go, &rust, &mut out);
        out
    };
    // `""` equals `null` only for the Go []byte fields.
    assert!(check(json!({"Payload": null}), json!({"payload": ""})).is_empty());
    assert!(check(json!({"RawTail": null}), json!({"raw_tail": ""})).is_empty());
    assert_eq!(
        check(json!({"Status": null}), json!({"status": ""})).len(),
        1
    );
    assert_eq!(
        check(json!({"Status": ""}), json!({"status": null})).len(),
        1
    );
    // `null` equals `[]`, not `{}`.
    assert!(check(json!({"Items": null}), json!({"items": []})).is_empty());
    assert_eq!(
        check(json!({"Fields": null}), json!({"fields": {}})).len(),
        1
    );
    // Key collisions after normalisation are reported.
    assert_eq!(
        check(json!({"a_b": 1, "AB": 1}), json!({"ab": 1})).len(),
        1,
        "go-side collision"
    );
    // Integers, floats bit for bit, `5` against `5.0`.
    assert!(check(json!(5), json!(5.0)).is_empty());
    assert_eq!(check(json!(0.1), json!(0.30000000000000004 - 0.2)).len(), 1);
    assert!(check(json!([1, 2]), json!([1, 2])).is_empty());
    assert_eq!(check(json!([1, 2]), json!([1])).len(), 1);
}
