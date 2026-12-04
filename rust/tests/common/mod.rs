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
