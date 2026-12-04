//! Helpers shared by the integration tests. Cargo compiles this module into every test crate,
//! so unused items are allowed.
#![allow(dead_code)]

use std::io::Read;
use std::sync::Arc;

use txmlconnector_native::testserver::Server;

/// The test login of the Go tests.
pub const TEST_LOGIN: &str = "TESTLOGIN";
/// The test password of the Go tests (`testPassword`).
pub const TEST_PASSWORD: &str = "TESTPASS";

/// Reads a hex fixture (optionally `.gz`) of the Go tree; `rel` is relative to `native/`.
pub fn fixture(rel: &str) -> Vec<u8> {
    let path = format!("{}/../native/{rel}", env!("CARGO_MANIFEST_DIR"));
    let raw = std::fs::read(&path).unwrap_or_else(|e| panic!("fixture {path}: {e}"));
    let raw = if rel.ends_with(".gz") {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(raw.as_slice())
            .read_to_end(&mut out)
            .unwrap_or_else(|e| panic!("gunzip {path}: {e}"));
        out
    } else {
        raw
    };
    let text: Vec<u8> = raw
        .into_iter()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    hex::decode(&text).unwrap_or_else(|e| panic!("hex fixture {rel}: {e}"))
}

/// A server with the demo-server dictionaries and the 499-instrument snapshot, so a client can
/// subscribe before `run` starts (Go `newRunServer`).
pub fn new_run_server() -> Arc<Server> {
    let mut srv = Server::new();
    srv.startup = fixture("records/testdata/startup-demo.hex");
    srv.snapshot = fixture("records/testdata/main1-demo.hex.gz");
    Arc::new(srv)
}

/// A server with the demo-server dictionaries only (Go `newTestServer`).
pub fn new_startup_server() -> Server {
    let mut srv = Server::new();
    srv.startup = fixture("records/testdata/startup-demo.hex");
    srv
}

/// The RQ_TIME reply payload: a packed `L` of Unix seconds (the server wall clock encoded as a
/// fake UTC instant) and the 16-byte zone block of the demo server (bias -180 minutes).
pub fn time_reply(wall_secs: i64) -> Vec<u8> {
    assert!((0..1 << 31).contains(&wall_secs));
    let mut m = wall_secs as u64;
    let mut out = vec![((m & 0xf) as u8) << 4];
    m >>= 4;
    while m != 0 {
        out.push(m as u8);
        m >>= 8;
    }
    out[0] |= (out.len() - 1) as u8;
    out.extend_from_slice(&[0x4c, 0xff, 0x00, 0x00, 0xc4, 0xff]);
    out.resize(out.len() + 10, 0);
    out
}

/// The current Unix time in whole seconds.
pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}
