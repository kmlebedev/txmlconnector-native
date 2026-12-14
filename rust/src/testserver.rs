//! Port of `native/testserver/testserver.go`: the server side of the TRANSAQ protocol for
//! offline tests. It accepts RQ_LOGIN/RQ_PWD, serves the dictionaries and the snapshot and
//! answers RQ_MAIN with the queued payload.
//!
//! **Unstable, not covered by semver**: compiled for this crate's tests and under the
//! `testserver` feature only.
//!
//! Configure the public fields before the first dial, then share the server:
//!
//! ```ignore
//! let mut srv = Server::new();
//! srv.startup = startup_bytes;
//! let srv = std::sync::Arc::new(srv);
//! let dial = srv.dialer();
//! ```
//!
//! Protocol errors the server notices (Go: `t.Errorf`) are collected in [`Server::errors`](crate::testserver::Server::errors);
//! tests assert that the list is empty.

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio::sync::watch;

use crate::crypto::{Cipher, DEFAULT_SYNC, KEY_SIZE, password_key};
use crate::session::{
    RQ_GET_NEWS, RQ_HISTORY, RQ_HISTORY_EXT, RQ_LOGIN, RQ_LOGOUT, RQ_MAIN, RQ_PWD, RQ_RECOVER,
    RQ_RELOGIN, RQ_SEC_SPEC, RQ_STARTUP, RQ_SUBSCRIBE, RQ_SUBSCRIBE_TICKS, RQ_TICKS, RQ_TIME,
};
use crate::transport::{AsyncStream, DialFn};
use crate::wire::{Direction, Frame, KIND_BYE, KIND_REPLY, Keys, Writer};

/// The reply flags of a normal reply, for [`Server::handle`].
pub const REPLY_FLAGS: u8 = KIND_REPLY;
/// The flags of a BYE frame, for [`Server::handle`] replies that refuse a request.
pub const BYE_FLAGS: u8 = KIND_BYE;
/// The login the server expects.
pub const LOGIN: &str = "TESTLOGIN";
/// The password the server expects; it also wraps the session key issued in the RQ_PWD reply.
pub const PASSWORD: &str = "TESTPASS";
/// The token returned in the RQ_RELOGIN reply by default.
pub const DEFAULT_RELOGIN_TOKEN: &str = "TESTTOKEN";
/// The server id reported in RQ_PWD and in RQ_RELOGIN by default.
const DEFAULT_SID: u8 = 7;

/// The demo-server RQ_TIME reply: 2026-11-03 21:03:03, Russian Standard Time (bias -180
/// minutes).
const RQ_TIME_REPLY: [u8; 21] = [
    0x74, 0xc0, 0xa4, 0xae, 0x06, 0x4c, 0xff, 0x00, 0x00, 0xc4, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Overrides the default answer for one request type: gets the request payload and returns the
/// reply flags and payload.
type ReplyHandler = Arc<dyn Fn(&[u8]) -> (u8, Vec<u8>) + Send + Sync>;

/// A request the server received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestFrame {
    /// Request type (RQ_*).
    pub typ: u8,
    /// Request payload.
    pub payload: Vec<u8>,
}

#[derive(Default)]
struct State {
    requests: Vec<RequestFrame>,
    handlers: HashMap<u8, ReplyHandler>,
    logouts: usize,
    pending: Vec<u8>,
    /// Carries the `history_parts` one RQ_MAIN reply per part (each part is a separate DLL
    /// reply; R_HISTORY is not length-delimited, so several records in one payload cannot be
    /// split reliably).
    history_queue: Vec<Vec<u8>>,
    delay: Duration,
    reply_delays: HashMap<u8, Duration>,
    /// Request types answered by closing the connection.
    rejected: HashSet<u8>,
    errors: Vec<String>,
}

/// The server side of native sessions. The public fields are read when a connection starts
/// being served, so set them (on the value returned by [`Server::new`]) before wrapping it in
/// an `Arc` and dialing; use [`Server::set_main_delay`] to change the poll delay later.
pub struct Server {
    /// The RQ_STARTUP reply payload; the native client needs a valid one, so tests pass a
    /// dictionary fixture.
    pub startup: Vec<u8>,
    /// The first RQ_MAIN reply of every connection; empty means an empty snapshot. Unless
    /// `no_snapshot_state` is set, the state record 0x05 is prepended to it as the real server
    /// does.
    pub snapshot: Vec<u8>,
    /// Keeps the load state record 0x05 out of the first RQ_MAIN reply.
    pub no_snapshot_state: bool,
    /// Queued for the first RQ_MAIN reply after RQ_SUBSCRIBE.
    pub after_subscribe: Vec<u8>,
    /// Delays every RQ_MAIN reply.
    pub main_delay: Duration,
    /// The PRO# field of the RQ_PWD reply; 0 leaves the optional tail out, so the client keeps
    /// the DLL default 62.
    pub protocol: u16,
    /// The RQ_PWD session timeout in seconds; 0 means the demo-server value of 120. The
    /// client uses it as the recovery limit.
    pub session_timeout: i32,
    /// The server id reported in RQ_PWD (and by RQ_RELOGIN when `relogin_sid` is 0).
    pub sid: u8,
    /// The RQ_TICKS reply payload (synthetic until the live capture lands; the format is D/I).
    pub ticks_reply: Vec<u8>,
    /// Queued as RQ_MAIN payloads in reply to RQ_HISTORY_EXT (the gethistorydata candle
    /// records of the tests).
    pub history_parts: Vec<Vec<u8>>,
    /// The RQ_SEC_SPEC reply payload (the RQ_SEC_SPEC records of
    /// `native/testdata/secinfo-live.hex.gz` in tests); empty replies empty.
    pub sec_spec: Vec<u8>,
    /// Makes the RQ_SEC_SPEC reply malformed (a mismatched reply type), so the client's
    /// best-effort spec refresh fails.
    pub sec_spec_error: bool,
    /// The token returned in the RQ_RELOGIN reply.
    pub relogin_token: Vec<u8>,
    /// Overrides the SID of the RQ_RELOGIN reply: 0 reports the RQ_PWD SID (the same server),
    /// another value simulates a different server (the DLL error -0xe, forcing the full-login
    /// fallback).
    pub relogin_sid: u8,
    /// Wraps the session key.
    pub password: String,

    state: Mutex<State>,
    /// Bumped by [`Server::drop_connections`]; every serving task watches it.
    drop_gen: watch::Sender<u64>,
}

impl Default for Server {
    fn default() -> Self {
        Server::new()
    }
}

impl Server {
    /// A server with the defaults of Go `New`.
    pub fn new() -> Server {
        Server {
            startup: Vec::new(),
            snapshot: Vec::new(),
            no_snapshot_state: false,
            after_subscribe: Vec::new(),
            main_delay: Duration::ZERO,
            protocol: 0,
            session_timeout: 0,
            sid: DEFAULT_SID,
            ticks_reply: Vec::new(),
            history_parts: Vec::new(),
            sec_spec: Vec::new(),
            sec_spec_error: false,
            relogin_token: DEFAULT_RELOGIN_TOKEN.as_bytes().to_vec(),
            relogin_sid: 0,
            password: PASSWORD.to_owned(),
            state: Mutex::new(State::default()),
            drop_gen: watch::channel(0).0,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fail(&self, msg: String) {
        self.lock().errors.push(msg);
    }

    /// A dial function that opens an in-memory connection to a fresh server-side session and
    /// serves it in the background. The address is ignored. Needs a Tokio runtime.
    pub fn dialer(self: &Arc<Self>) -> DialFn {
        let srv = Arc::clone(self);
        Arc::new(move |_addr: String| {
            let srv = Arc::clone(&srv);
            Box::pin(async move {
                let (client, server) = tokio::io::duplex(1 << 20);
                // Subscribe before returning: a drop_connections() right after the dial then
                // closes this connection too.
                let rx = srv.drop_gen.subscribe();
                srv.lock().delay = srv.main_delay;
                tokio::spawn(async move { srv.serve(server, rx).await });
                Ok::<Box<dyn AsyncStream>, io::Error>(Box::new(client))
            })
        })
    }

    /// Closes the server side of every live connection, simulating a lost link.
    pub fn drop_connections(&self) {
        self.drop_gen.send_modify(|g| *g += 1);
    }

    /// Changes the delay applied to RQ_MAIN replies.
    pub fn set_main_delay(&self, d: Duration) {
        self.lock().delay = d;
    }

    /// Appends `payload` to the next RQ_MAIN reply (the tests use it to deliver order updates
    /// after a transaction reply).
    pub fn queue_main(&self, payload: Vec<u8>) {
        self.lock().pending.extend_from_slice(&payload);
    }

    /// The number of queued RQ_MAIN payload bytes ([`Server::queue_main`] and
    /// `after_subscribe`) the server has not answered yet (Go `PendingMain`).
    pub fn pending_main(&self) -> usize {
        self.lock().pending.len()
    }

    /// Sets a custom reply for a request type; `f` gets the request payload and returns the
    /// reply flags and payload.
    pub fn handle(&self, typ: u8, f: impl Fn(&[u8]) -> (u8, Vec<u8>) + Send + Sync + 'static) {
        self.lock().handlers.insert(typ, Arc::new(f));
    }

    /// Delays the reply to every request of type `typ` (the request is recorded at once, the
    /// reply is written after `d`; a drop during the delay closes the link without a reply).
    /// A very long delay makes the server effectively never answer.
    pub fn set_reply_delay(&self, typ: u8, d: Duration) {
        self.lock().reply_delays.insert(typ, d);
    }

    /// Makes the server refuse every later request of type `typ` (for example RQ_RELOGIN or
    /// RQ_PWD) by closing the connection without a reply: the client sees EOF. The request is
    /// still recorded.
    pub fn reject(&self, typ: u8) {
        self.lock().rejected.insert(typ);
    }

    /// The requests received so far, in wire order.
    pub fn requests(&self) -> Vec<RequestFrame> {
        self.lock().requests.clone()
    }

    /// The number of RQ_LOGOUT requests seen.
    pub fn logouts(&self) -> usize {
        self.lock().logouts
    }

    /// The protocol errors the server noticed (Go: `t.Errorf`); empty in a healthy test.
    pub fn errors(&self) -> Vec<String> {
        self.lock().errors.clone()
    }

    async fn serve(self: Arc<Self>, mut nc: DuplexStream, mut dropped: watch::Receiver<u64>) {
        // The snapshot and the after-subscribe payload are per connection, as in Go.
        let mut snapshot = Some(self.snapshot.clone()).filter(|s| !s.is_empty());
        let no_snapshot_state = self.no_snapshot_state;
        let mut state_sent = false;
        let mut after_subscribe = self.after_subscribe.clone();
        let session_timeout = if self.session_timeout <= 0 {
            120
        } else {
            self.session_timeout
        };

        let pw_key = match Cipher::new(&password_key(&self.password)) {
            Ok(c) => c,
            Err(e) => {
                self.fail(format!("testserver: password key: {e}"));
                return;
            }
        };
        let session_key: Vec<u8> = (0..KEY_SIZE).map(|i| 0x40 + i as u8).collect();
        let session_sync = [0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77];
        let session = || Keys::new(&session_key, session_sync);

        let mut keys = Keys::default_keys();
        loop {
            let f = tokio::select! {
                // Biased: a drop wins over an already buffered request.
                biased;
                _ = dropped.changed() => return,
                r = keys.decode(Direction::ClientToServer, &mut nc) => match r {
                    Ok(f) => f,
                    Err(_) => return,
                },
            };
            let (handler, reply_delay, rejected) = {
                let mut st = self.lock();
                st.requests.push(RequestFrame {
                    typ: f.typ,
                    payload: f.payload.clone(),
                });
                (
                    st.handlers.get(&f.typ).cloned(),
                    st.reply_delays.get(&f.typ).copied(),
                    st.rejected.contains(&f.typ),
                )
            };
            if rejected {
                return;
            }
            if let Some(d) = reply_delay {
                tokio::select! {
                    biased;
                    _ = dropped.changed() => return,
                    _ = tokio::time::sleep(d) => {}
                }
            }

            if let Some(h) = handler {
                let (flags, payload) = h(&f.payload);
                if reply(&keys, &mut nc, flags, f.typ, &payload).await.is_err() {
                    return;
                }
                if f.typ == RQ_PWD || f.typ == RQ_RELOGIN {
                    match session() {
                        Ok(k) => keys = k,
                        Err(e) => {
                            self.fail(format!("testserver: session keys: {e}"));
                            return;
                        }
                    }
                }
                continue;
            }

            let (typ, payload): (u8, Vec<u8>) = match f.typ {
                RQ_LOGIN => (f.typ, vec![0, 8, 1, 2, 3, 4, 5, 6, 7, 8]),
                RQ_PWD => {
                    let mut enc_key = session_key.clone();
                    pw_key.cfb_encrypt(DEFAULT_SYNC, &mut enc_key);
                    let mut enc_sync = session_sync;
                    pw_key.cfb_encrypt(DEFAULT_SYNC, &mut enc_sync);
                    (f.typ, self.pwd_reply(&enc_key, &enc_sync, session_timeout))
                }
                RQ_SUBSCRIBE_TICKS => (f.typ, Vec::new()),
                RQ_TICKS => (f.typ, self.ticks_reply.clone()),
                RQ_HISTORY_EXT | RQ_HISTORY => {
                    self.lock()
                        .history_queue
                        .extend(self.history_parts.iter().cloned());
                    (f.typ, Vec::new())
                }
                RQ_SEC_SPEC => {
                    let t = if self.sec_spec_error {
                        f.typ + 1
                    } else {
                        f.typ
                    };
                    (t, self.sec_spec.clone())
                }
                // The recorder polls news headers from Run; the test double has no news, so
                // an empty reply is the correct answer and keeps the session alive for the
                // book/trade assertions.
                RQ_GET_NEWS => (f.typ, Vec::new()),
                RQ_TIME => (f.typ, RQ_TIME_REPLY.to_vec()),
                RQ_STARTUP => (f.typ, self.startup.clone()),
                RQ_MAIN => {
                    let (payload, delay) = {
                        let mut st = self.lock();
                        let mut payload = snapshot.take().unwrap_or_default();
                        if payload.is_empty() {
                            payload = std::mem::take(&mut st.pending);
                        }
                        if payload.is_empty() && !st.history_queue.is_empty() {
                            payload = st.history_queue.remove(0);
                        }
                        if !no_snapshot_state && !state_sent {
                            let mut with_state = Vec::with_capacity(payload.len() + 1);
                            with_state.push(crate::records::TAG_STATE);
                            with_state.extend_from_slice(&payload);
                            payload = with_state;
                            state_sent = true;
                        }
                        (payload, st.delay)
                    };
                    // A drop during the delay closes the link before any reply is written.
                    tokio::select! {
                        biased;
                        _ = dropped.changed() => return,
                        _ = tokio::time::sleep(delay) => {}
                    }
                    (f.typ, payload)
                }
                RQ_SUBSCRIBE => {
                    self.lock().pending = std::mem::take(&mut after_subscribe);
                    (f.typ, Vec::new())
                }
                RQ_RELOGIN => {
                    let sid = if self.relogin_sid != 0 {
                        self.relogin_sid
                    } else {
                        self.sid
                    };
                    let mut w = Writer::new();
                    w.byte(self.relogin_token.len() as u8);
                    w.raw(&self.relogin_token);
                    w.byte(sid);
                    (f.typ, w.into_bytes())
                }
                // RQ_RECOVER already carries the session keys: answer on the same keys, the
                // DLL does not parse the payload.
                RQ_RECOVER => (f.typ, Vec::new()),
                RQ_LOGOUT => {
                    self.lock().logouts += 1;
                    return;
                }
                other => {
                    self.fail(format!("testserver: unexpected request type {other}"));
                    return;
                }
            };
            if reply(&keys, &mut nc, KIND_REPLY, typ, &payload)
                .await
                .is_err()
            {
                return;
            }
            if f.typ == RQ_PWD || f.typ == RQ_RELOGIN {
                match session() {
                    Ok(k) => keys = k,
                    Err(e) => {
                        self.fail(format!("testserver: session keys: {e}"));
                        return;
                    }
                }
            }
        }
    }

    /// The RQ_PWD reply: status, the wrapped session key and sync, then the info fields.
    fn pwd_reply(&self, enc_key: &[u8], enc_sync: &[u8], session_timeout: i32) -> Vec<u8> {
        let mut w = Writer::new();
        w.byte(0);
        w.raw(enc_key);
        w.raw(enc_sync);
        // Byte1..3, SessionTimeout, Byte4..7, Int1
        w.raw(&[0, 0, 0]);
        w.int32(session_timeout);
        w.raw(&[0, 0, 0, 0]);
        w.int32(0);
        // Flags, Byte8, SubBroker, Text1, Byte9, Text2, Text3, Byte10
        w.raw(&[0; 8]);
        w.int32(4242); // UID
        w.byte(0); // Byte11
        w.byte(self.sid); // SID
        w.raw(&[0, 0]);
        w.int32(626); // SYS#
        w.int32(4); // BLD#
        if self.protocol != 0 {
            // Byte14, Int2, Text4, Text5, Text6, then PRO#.
            w.byte(0);
            w.int32(0);
            w.string("", 0xf);
            w.string("", 0x80);
            w.string("", 0x40);
            w.uint16(self.protocol);
        }
        w.into_bytes()
    }
}

/// Encodes and writes one server frame.
async fn reply(
    keys: &Keys,
    nc: &mut DuplexStream,
    flags: u8,
    typ: u8,
    payload: &[u8],
) -> io::Result<()> {
    let out = keys
        .encode(
            Direction::ServerToClient,
            &Frame {
                flags,
                typ,
                payload: payload.to_vec(),
            },
        )
        .map_err(|e| io::Error::other(e.to_string()))?;
    nc.write_all(&out).await?;
    nc.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Config, Conn};
    use crate::testutil::fixture;

    fn cfg() -> Config {
        Config {
            login: LOGIN.into(),
            password: PASSWORD.into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn reconnect_serves_snapshot_per_connection() {
        let mut srv = Server::new();
        srv.snapshot = vec![1, 2, 3];
        let srv = Arc::new(srv);
        let dial = srv.dialer();
        for _ in 0..2 {
            let stream = dial("x".into()).await.unwrap();
            let (mut c, _) = Conn::login(stream, &cfg()).await.unwrap();
            assert_eq!(
                c.main().await.unwrap().payload,
                [crate::records::TAG_STATE, 1, 2, 3]
            );
            assert!(c.main().await.unwrap().payload.is_empty());
        }
        assert!(srv.errors().is_empty());
    }

    #[tokio::test]
    async fn drop_during_main_delay_sends_no_reply() {
        let mut srv = Server::new();
        srv.snapshot = vec![9];
        srv.main_delay = Duration::from_millis(300);
        let srv = Arc::new(srv);
        let dial = srv.dialer();
        let stream = dial("x".into()).await.unwrap();
        let (mut c, _) = Conn::login(stream, &cfg()).await.unwrap();
        let s2 = Arc::clone(&srv);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            s2.drop_connections();
        });
        let err = c.main().await.expect_err("no MAIN reply after a drop");
        assert!(err.is_transport(), "{err:?}");
        assert!(srv.errors().is_empty());
    }

    #[tokio::test]
    async fn testserver_login_and_main() {
        let startup = fixture("records/testdata/startup-demo.hex");
        let snapshot = fixture("records/testdata/main1-demo.hex.gz");
        let mut srv = Server::new();
        srv.startup = startup.clone();
        srv.snapshot = snapshot.clone();
        let srv = Arc::new(srv);

        let dial = srv.dialer();
        let stream = dial("demo:3939".into()).await.unwrap();
        let cfg = Config {
            login: LOGIN.into(),
            password: PASSWORD.into(),
            ..Default::default()
        };
        let (mut c, info) = Conn::login(stream, &cfg).await.unwrap();
        assert_eq!(info.sid, DEFAULT_SID);
        assert_eq!(c.startup().await.unwrap(), startup);
        let mut with_state = vec![crate::records::TAG_STATE];
        with_state.extend_from_slice(&snapshot);
        assert_eq!(c.main().await.unwrap().payload, with_state);
        assert!(c.main().await.unwrap().payload.is_empty());

        let types: Vec<u8> = srv.requests().iter().map(|r| r.typ).collect();
        assert_eq!(types, [RQ_LOGIN, RQ_PWD, RQ_STARTUP, RQ_MAIN, RQ_MAIN]);
        assert!(srv.errors().is_empty(), "{:?}", srv.errors());
    }
}
