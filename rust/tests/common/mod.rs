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

/// Packs a non-negative integer like the wire `L`/`G` (low nibble in the head byte, the rest
/// little-endian).
pub fn pack_uint(v: u64) -> Vec<u8> {
    let mut out = vec![((v & 0xf) as u8) << 4];
    let mut m = v >> 4;
    while m != 0 {
        out.push(m as u8);
        m >>= 8;
    }
    out[0] |= (out.len() - 1) as u8;
    out
}

/// A sized record: tag, big-endian size, body.
pub fn sized_record(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag, (body.len() >> 8) as u8, body.len() as u8];
    out.extend_from_slice(body);
    out
}

/// The R_SEC_NEW record (0x28) of a fixture security in the demo snapshot, with the
/// session-local secid replaced (Go `secNewRecord`). The record layout starts with
/// `W secid, B market, B kind, B class, Z25 seccode`, so the code is found at offset 6.
pub fn sec_new_record(sec_code: &str, sec_id: u16) -> Vec<u8> {
    let snapshot = fixture("records/testdata/main1-demo.hex.gz");
    let mut needle = sec_code.as_bytes().to_vec();
    needle.push(0);
    let mut from = 0;
    while let Some(pos) = snapshot[from..]
        .windows(needle.len())
        .position(|w| w == needle.as_slice())
    {
        let at = from + pos;
        from = at + 1;
        if at < 8 || snapshot[at - 8] != 0x28 {
            continue;
        }
        let len = usize::from(snapshot[at - 7]) << 8 | usize::from(snapshot[at - 6]);
        if at - 5 + len > snapshot.len() || len < 20 {
            continue;
        }
        let mut body = snapshot[at - 5..at - 5 + len].to_vec();
        body[0] = (sec_id >> 8) as u8;
        body[1] = sec_id as u8;
        return sized_record(0x28, &body);
    }
    panic!("the fixture has no {sec_code} R_SEC_NEW record");
}

/// The numeric client id and the R_CLN_NEW record of the live snapshot tail (the client code
/// is `TESTCLIEN`).
pub fn tail_client() -> (u64, Vec<u8>) {
    let tail = fixture("testdata/snapshot-tail-live.hex");
    let at = tail
        .windows(9)
        .position(|w| w == b"TESTCLIEN")
        .expect("the tail has no client record");
    for start in at.saturating_sub(12)..at {
        if tail[start] != 2 {
            continue;
        }
        let len = usize::from(tail[start + 1]) << 8 | usize::from(tail[start + 2]);
        if len > 200 || start + 3 + len <= at || start + 3 + len > tail.len() {
            continue;
        }
        let body = &tail[start + 3..start + 3 + len];
        let n = usize::from(body[0] & 7) + 1;
        let mut m = 0u64;
        for i in (1..n).rev() {
            m = m << 8 | u64::from(body[i]);
        }
        let id = m << 4 | u64::from(body[0] >> 4);
        return (id, tail[start..start + 3 + len].to_vec());
    }
    panic!("the tail has no R_CLN_NEW record");
}

/// A load snapshot with the SBER security and the live client record, so a trade of that
/// client resolves (Go `clientSnapshot`).
pub fn client_snapshot() -> Vec<u8> {
    let mut out = sec_new_record("SBER", 26);
    out.extend(tail_client().1);
    out
}

/// The client trade fixture with its numeric client id replaced (Go `patchTradeClient`).
pub fn trade_with_client(client_id: u64) -> Vec<u8> {
    let rec = fixture("records/testdata/trade-inject.hex");
    assert_eq!(rec[0], 0x04);
    let body = &rec[3..];
    // W secid, W board, then the packed client id (three bytes in the fixture).
    let n = usize::from(body[4] & 7) + 1;
    let mut patched = body[..4].to_vec();
    patched.extend(pack_uint(client_id));
    patched.extend_from_slice(&body[4 + n..]);
    sized_record(0x04, &patched)
}

/// The hex of every RQ_SUBSCRIBE payload the server saw (Go `subscribePayloads`).
pub fn subscribe_payloads(srv: &Server) -> Vec<String> {
    srv.requests()
        .into_iter()
        .filter(|r| r.typ == 10)
        .map(|r| hex::encode(r.payload))
        .collect()
}

/// The number of requests of a type the server saw.
pub fn count_requests(srv: &Server, typ: u8) -> usize {
    srv.requests().iter().filter(|r| r.typ == typ).count()
}
