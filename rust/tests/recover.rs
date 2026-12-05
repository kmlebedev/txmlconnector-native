//! Session recovery of `Client` (port of `native/recover_test.go` without the Connector tests):
//! the DLL short recovery (RQ_RELOGIN + RQ_RECOVER on a fresh connection), the recovery window,
//! the fatal refusals, the `ServerStatus` events of `run` and the explicit `Client::reconnect`.

mod common;

use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;
use txmlconnector_native::model::{Event, ServerStatus, Symbol, Trade};
use txmlconnector_native::testserver::{BYE_FLAGS, REPLY_FLAGS, Server};
use txmlconnector_native::{Client, ClientConfig, DialFn, Error, RunOptions};

use common::{
    TEST_LOGIN, TEST_PASSWORD, count_requests, fixture, new_startup_server, sec_new_record,
    sized_record, subscribe_payloads,
};

const RQ_MAIN: u8 = 5;
const RQ_SUBSCRIBE: u8 = 10;
const RQ_PWD: u8 = 46;
const RQ_TIME: u8 = 50;
const RQ_STARTUP: u8 = 9;
const RQ_RELOGIN: u8 = 63;
const RQ_RECOVER: u8 = 64;
const TAG_ALL_TRADE: u8 = 0x08;
const WAIT: Duration = Duration::from_secs(10);

/// The R_ALLTRADE records of a fixture, as (tag, body) pairs of its sized records.
fn all_trade_bodies(rel: &str) -> Vec<Vec<u8>> {
    let data = fixture(rel);
    let mut out = Vec::new();
    let mut at = 0;
    while at + 3 <= data.len() {
        let tag = data[at];
        let len = usize::from(data[at + 1]) << 8 | usize::from(data[at + 2]);
        let body = data[at + 3..at + 3 + len].to_vec();
        at += 3 + len;
        if tag == TAG_ALL_TRADE {
            out.push(body);
        }
    }
    out
}

/// One R_ALLTRADE record of the inject fixture with the session-local secid replaced (Go
/// `tradeRecord`).
fn trade_record(idx: usize, sec_id: u16) -> Vec<u8> {
    let mut body = all_trade_bodies("records/testdata/alltrades-inject1.hex")
        .into_iter()
        .nth(idx)
        .expect("fixture trade");
    body[0] = (sec_id >> 8) as u8;
    body[1] = sec_id as u8;
    sized_record(TAG_ALL_TRADE, &body)
}

fn sber() -> Symbol {
    Symbol::new("TQBR", "SBER")
}

/// A dial function: the first call goes to `first`, later ones to `second` once `allow` is set
/// and fail with "connection refused" before that (or always, without a second server).
fn two_server_dial(
    first: &Arc<Server>,
    second: Option<&Arc<Server>>,
    allow: Arc<AtomicBool>,
) -> (DialFn, Arc<AtomicUsize>) {
    let d1 = first.dialer();
    let d2 = second.map(|s| s.dialer());
    let count = Arc::new(AtomicUsize::new(0));
    let n = Arc::clone(&count);
    let dial: DialFn = Arc::new(move |addr: String| {
        let k = n.fetch_add(1, Ordering::SeqCst) + 1;
        match (&d2, k) {
            (_, 1) => d1(addr),
            (Some(d2), _) if allow.load(Ordering::SeqCst) => d2(addr),
            _ => Box::pin(async { Err(io::Error::other("connection refused")) }),
        }
    });
    (dial, count)
}

fn config(dial: DialFn) -> ClientConfig {
    let mut cfg = ClientConfig::default();
    cfg.address = "testserver:0".into();
    cfg.login = TEST_LOGIN.into();
    cfg.password = TEST_PASSWORD.into();
    cfg.dial = Some(dial);
    cfg
}

/// What the run handler saw.
#[derive(Default)]
struct Seen {
    statuses: Vec<ServerStatus>,
    trades: Vec<Trade>,
}

type Shared = Arc<Mutex<Seen>>;

fn spawn_run(
    c: &Client,
    seen: &Shared,
) -> tokio::task::JoinHandle<txmlconnector_native::Result<()>> {
    let c = c.clone();
    let seen = Arc::clone(seen);
    tokio::spawn(async move {
        c.run(
            RunOptions::with_rq_delay(Duration::from_millis(10)),
            move |events| {
                let mut s = seen.lock().unwrap();
                for ev in events {
                    match ev {
                        Event::ServerStatus(st) => s.statuses.push(st),
                        Event::Trade(t) => s.trades.push(t),
                        _ => {}
                    }
                }
                Ok(())
            },
        )
        .await
    })
}

fn statuses(seen: &Shared) -> Vec<ServerStatus> {
    seen.lock().unwrap().statuses.clone()
}

fn trades(seen: &Shared) -> Vec<Trade> {
    seen.lock().unwrap().trades.clone()
}

/// Waits (without blocking the runtime) until `cond` holds.
async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn join(
    task: tokio::task::JoinHandle<txmlconnector_native::Result<()>>,
) -> txmlconnector_native::Result<()> {
    tokio::time::timeout(Duration::from_secs(60), task)
        .await
        .expect("run did not return")
        .expect("run panicked")
}

fn is_recover(s: &ServerStatus) -> bool {
    s.connected && s.recover && s.err.is_empty()
}

fn is_connected(s: &ServerStatus) -> bool {
    s.connected && !s.recover && s.err.is_empty()
}

fn is_lost(s: &ServerStatus) -> bool {
    !s.connected && !s.recover && !s.err.is_empty()
}

/// The long path (Review Focus 3): the recovery window expires while the server is
/// unreachable, `run` reports the loss and returns `RecoveryTimeout`, and the explicit
/// `Client::reconnect` performs a full login: the catalog is rebuilt (SBER secid 26 -> 27), the
/// subscriptions are restored by symbol (001b002504) and the replayed trade is not delivered
/// twice.
#[tokio::test]
async fn recover_resubscribes_by_symbol() {
    let mut first = new_startup_server();
    // 300 is milliseconds per the RQ_PWD normalization: the recovery window stays short.
    first.session_timeout = 300;
    first.snapshot = sec_new_record("SBER", 26);
    first.after_subscribe = trade_record(0, 26);
    let first = Arc::new(first);
    let mut second = new_startup_server();
    second.snapshot = sec_new_record("SBER", 27);
    second.after_subscribe = [trade_record(0, 27), trade_record(1, 27)].concat();
    let second = Arc::new(second);

    let allow = Arc::new(AtomicBool::new(false));
    let (dial, _) = two_server_dial(&first, Some(&second), Arc::clone(&allow));
    let c = Client::dial(config(dial)).await.expect("dial");
    c.subscribe_all_trades(&[sber()]).await.unwrap();
    assert_eq!(subscribe_payloads(&first), ["001a002504"]);

    let seen = Shared::default();
    let task = spawn_run(&c, &seen);
    wait_for("the first trade", || !trades(&seen).is_empty()).await;
    first.drop_connections();
    let err = join(task).await.unwrap_err();
    match &err {
        Error::RecoveryTimeout { ttl, last } => {
            assert_eq!(*ttl, Duration::from_millis(300));
            // The dial failure must not look like a different server.
            assert_eq!(last.to_string(), "dial: connection refused");
        }
        other => panic!("run = {other:?}, want RecoveryTimeout"),
    }
    assert_eq!(
        err.to_string(),
        "transaq: connection lost and not recovered within 300ms: dial: connection refused"
    );
    assert_eq!(trades(&seen).len(), 1, "trades before the reconnect");
    let st = statuses(&seen);
    assert!(
        st.len() == 2 && is_recover(&st[0]) && is_lost(&st[1]),
        "statuses = {st:?}, want recover=true then connected=false with err"
    );
    assert_eq!(st[1].err, err.to_string());

    // The DLL leaves the full connect to the XML client; the typed API has `reconnect`.
    allow.store(true, Ordering::SeqCst);
    c.reconnect().await.expect("reconnect");
    assert_eq!(subscribe_payloads(&second), ["001b002504"]);
    let task = spawn_run(&c, &seen);
    wait_for("the second trade", || trades(&seen).len() >= 2).await;
    task.abort();
    let tr = trades(&seen);
    assert_eq!(tr.len(), 2, "trade 1 once, trade 2: {tr:?}");
    assert_eq!(
        (tr[0].trade_no, tr[1].trade_no),
        (9_000_000_001, 9_000_000_002)
    );
    assert!(
        tr[1].sec_code == "SBER" && tr[1].sec_id == 27,
        "trade 2 = {:?}, want SBER resolved from the rebuilt catalog",
        tr[1]
    );
    assert_eq!(c.symbol_by_sec_id(27), Some(sber()));
    assert!(first.errors().is_empty() && second.errors().is_empty());
}

/// The RQ_RELOGIN SID check is unconditional (a recorded SID of 0 must not skip it) and a
/// mismatch (-0xe) is not fatal: it is retried until session_timeout.
#[tokio::test(start_paused = true)]
async fn recover_strict_sid() {
    let mut first = new_startup_server();
    first.sid = 0; // the RQ_PWD reply reports SID 0
    first.session_timeout = 2000; // 2 s window, so several 1 s retries happen
    let first = Arc::new(first);
    let mut second = new_startup_server();
    second.relogin_sid = 99; // another server: every RQ_RELOGIN fails -0xe
    let second = Arc::new(second);
    let (dial, _) = two_server_dial(&first, Some(&second), Arc::new(AtomicBool::new(true)));
    let c = Client::dial(config(dial)).await.expect("dial");
    assert_eq!(c.info().sid(), 0);

    let seen = Shared::default();
    let task = spawn_run(&c, &seen);
    wait_for("two polls", || count_requests(&first, RQ_MAIN) >= 2).await;
    let start = Instant::now();
    first.drop_connections();
    let err = join(task).await.unwrap_err();
    let elapsed = start.elapsed();
    match &err {
        Error::RecoveryTimeout { last, .. } => assert_eq!(
            last.to_string(),
            "transaq: reconnect to a different server: SID 99 instead of 0"
        ),
        other => panic!("run = {other:?}, want RecoveryTimeout of NotSameServer"),
    }
    assert!(
        elapsed >= Duration::from_secs(1),
        "gave up after {elapsed:?}: -0xe must be retried until the window"
    );
    let relogins = count_requests(&second, RQ_RELOGIN);
    assert!(relogins >= 2, "RQ_RELOGIN attempts = {relogins}");
    assert_eq!(count_requests(&second, RQ_RECOVER), 0);
}

/// The DLL short recovery: redial, RQ_RELOGIN (default keys) and RQ_RECOVER (session keys);
/// the catalog and the subscriptions are kept (no second RQ_TIME/RQ_STARTUP/RQ_SUBSCRIBE) and
/// `run` reports recover=true, then a plain connected status.
#[tokio::test]
async fn recover_short_path_keeps_session() {
    let mut first = new_startup_server();
    first.snapshot = sec_new_record("SBER", 26);
    first.after_subscribe = trade_record(0, 26);
    let first = Arc::new(first);
    let second = Arc::new(new_startup_server()); // accepts RQ_RELOGIN and RQ_RECOVER
    let (dial, _) = two_server_dial(&first, Some(&second), Arc::new(AtomicBool::new(true)));
    let c = Client::dial(config(dial)).await.expect("dial");
    c.subscribe_all_trades(&[sber()]).await.unwrap();

    let seen = Shared::default();
    let task = spawn_run(&c, &seen);
    wait_for("the first trade", || !trades(&seen).is_empty()).await;
    first.drop_connections();
    wait_for("the recovered status", || {
        statuses(&seen).iter().any(is_connected)
    })
    .await;
    // The run keeps polling over the restored connection.
    wait_for("a poll on the new link", || {
        count_requests(&second, RQ_MAIN) >= 1
    })
    .await;
    task.abort();
    let st = statuses(&seen);
    assert!(
        st.len() == 2 && is_recover(&st[0]) && is_connected(&st[1]),
        "statuses = {st:?}, want recover=true then a plain connected one"
    );
    assert_eq!(c.symbol_by_sec_id(26), Some(sber()), "catalog was rebuilt");

    let reqs = second.requests();
    let relogins: Vec<_> = reqs.iter().filter(|r| r.typ == RQ_RELOGIN).collect();
    let recovers: Vec<_> = reqs.iter().filter(|r| r.typ == RQ_RECOVER).collect();
    assert_eq!((relogins.len(), recovers.len()), (1, 1));
    assert_eq!(hex::encode(&relogins[0].payload), "544553544c4f47494e00");
    let token = &second.relogin_token;
    let p = &recovers[0].payload;
    assert!(
        p.len() > token.len() && p.starts_with(token) && p[token.len()..] != [0],
        "RQ_RECOVER payload = {}, want the token + a positive lastSeq",
        hex::encode(p)
    );
    for typ in [RQ_TIME, RQ_STARTUP, RQ_SUBSCRIBE, RQ_PWD] {
        assert_eq!(
            count_requests(&second, typ),
            0,
            "short recovery resent {typ}"
        );
    }
    assert!(first.errors().is_empty() && second.errors().is_empty());
}

/// The DLL fatal conditions of the recovery loop (docs/protocol/connect.md, "Recover
/// unavailable."), observed through `run`: BYE and a wrong RELOGIN/RECOVER reply give up at
/// once; a SID mismatch and a failed dial are retried until the window expires. The CRC cases
/// the test server cannot produce are pinned by the unit table in `src/client/recover.rs`.
#[tokio::test(start_paused = true)]
async fn recover_fatal_classification() {
    struct Case {
        name: &'static str,
        setup: fn(&mut Server),
        reachable: bool,
        fatal: bool,
        last: &'static str,
    }
    let cases = [
        Case {
            name: "bye",
            setup: |s| s.handle(RQ_RELOGIN, |_| (BYE_FLAGS, Vec::new())),
            reachable: true,
            fatal: true,
            last: "transaq: connection closed by server (BYE)",
        },
        Case {
            name: "incorrect relogin",
            setup: |s| s.handle(RQ_RELOGIN, |_| (REPLY_FLAGS, Vec::new())),
            reachable: true,
            fatal: true,
            last: "transaq: incorrect server RELOGIN response: RQ_RELOGIN reply: wire: short buffer",
        },
        Case {
            name: "incorrect recover",
            setup: |s| s.handle(RQ_RECOVER, |_| (BYE_FLAGS, Vec::new())),
            reachable: true,
            fatal: true,
            last: "transaq: incorrect server RECOVER response: flags 0x3 type 0x40",
        },
        Case {
            name: "not same server",
            setup: |s| s.relogin_sid = 99,
            reachable: true,
            fatal: false,
            last: "transaq: reconnect to a different server: SID 99 instead of 7",
        },
        Case {
            name: "dial",
            setup: |_| {},
            reachable: false,
            fatal: false,
            last: "dial: connection refused",
        },
    ];
    for case in cases {
        let mut first = new_startup_server();
        first.session_timeout = 20; // a 20 s window
        let first = Arc::new(first);
        let mut second = new_startup_server();
        (case.setup)(&mut second);
        let second = Arc::new(second);
        let (dial, dials) = two_server_dial(
            &first,
            Some(&second),
            Arc::new(AtomicBool::new(case.reachable)),
        );
        let c = Client::dial(config(dial)).await.expect("dial");
        let seen = Shared::default();
        let task = spawn_run(&c, &seen);
        wait_for("a poll", || count_requests(&first, RQ_MAIN) >= 1).await;
        let start = Instant::now();
        first.drop_connections();
        let err = join(task).await.unwrap_err();
        let elapsed = start.elapsed();
        let Error::RecoveryTimeout { last, .. } = &err else {
            panic!("{}: run = {err:?}, want RecoveryTimeout", case.name);
        };
        assert_eq!(last.to_string(), case.last, "{}", case.name);
        let attempts = dials.load(Ordering::SeqCst) - 1;
        if case.fatal {
            assert!(
                attempts == 1 && elapsed < Duration::from_secs(1),
                "{}: {attempts} attempts in {elapsed:?}, want one at once",
                case.name
            );
        } else {
            assert!(
                attempts >= 2 && elapsed >= Duration::from_secs(20),
                "{}: {attempts} attempts in {elapsed:?}, want retries until the window",
                case.name
            );
        }
        let st = statuses(&seen);
        assert!(
            st.len() == 2 && is_recover(&st[0]) && is_lost(&st[1]),
            "{}: statuses = {st:?}",
            case.name
        );
    }
}

/// `run` survives a dropped link: the handler sees recover=true, then connected=true, polling
/// resumes on the restored connection, and the same alltrades-inject1 replayed after the
/// recovery yields no duplicate trades.
#[tokio::test]
async fn drop_mid_run_reports_recover_then_connected() {
    let inject = fixture("records/testdata/alltrades-inject1.hex");
    let mut first = new_startup_server();
    first.snapshot = fixture("records/testdata/main1-demo.hex.gz");
    first.after_subscribe = inject.clone();
    let first = Arc::new(first);
    let second = Arc::new(new_startup_server());
    let (dial, _) = two_server_dial(&first, Some(&second), Arc::new(AtomicBool::new(true)));
    let c = Client::dial(config(dial)).await.expect("dial");
    c.subscribe_all_trades(&[sber(), Symbol::new("TQBR", "GAZP")])
        .await
        .unwrap();

    let seen = Shared::default();
    let task = spawn_run(&c, &seen);
    wait_for("the injected trades", || trades(&seen).len() >= 5).await;
    let before = trades(&seen);
    first.drop_connections();
    wait_for("the recovered status", || {
        statuses(&seen).iter().any(is_connected)
    })
    .await;
    let st = statuses(&seen);
    assert!(
        st.len() == 2 && is_recover(&st[0]) && is_connected(&st[1]),
        "statuses = {st:?}"
    );
    let dups = c.stats().duplicates;
    second.queue_main(inject);
    wait_for("the replay to be decoded", || {
        c.stats().duplicates >= dups + 5
    })
    .await;
    task.abort();
    assert_eq!(trades(&seen), before, "the replay must not deliver trades");
    assert_eq!(statuses(&seen).len(), 2);
    assert!(first.errors().is_empty() && second.errors().is_empty());
}

/// The recovery window under a paused clock: the server refuses RQ_RELOGIN and RQ_PWD (it
/// closes the link), so after session_timeout (20 s) `run` reports connected=false with the
/// error and returns `RecoveryTimeout`; `reconnect` then fails at the login.
#[tokio::test(start_paused = true)]
async fn recovery_window_expires() {
    let mut srv = new_startup_server();
    srv.session_timeout = 20;
    let srv = Arc::new(srv);
    let mut cfg = config(srv.dialer());
    cfg.session_timeout = Duration::from_secs(20);
    let c = Client::dial(cfg).await.expect("dial");
    assert_eq!(c.session_timeout(), Duration::from_secs(20));
    srv.reject(RQ_RELOGIN);
    srv.reject(RQ_PWD);

    let seen = Shared::default();
    let task = spawn_run(&c, &seen);
    wait_for("two polls", || count_requests(&srv, RQ_MAIN) >= 2).await;
    let start = Instant::now();
    srv.drop_connections();
    let err = join(task).await.unwrap_err();
    let elapsed = start.elapsed();
    let Error::RecoveryTimeout { ttl, last } = &err else {
        panic!("run = {err:?}, want RecoveryTimeout");
    };
    assert_eq!(*ttl, Duration::from_secs(20));
    assert_eq!(last.to_string(), "EOF");
    assert!(
        elapsed >= Duration::from_secs(20) && elapsed < Duration::from_secs(22),
        "gave up after {elapsed:?}"
    );
    assert!(
        count_requests(&srv, RQ_RELOGIN) >= 20,
        "one attempt per second"
    );
    let st = statuses(&seen);
    assert!(
        st.len() == 2 && is_recover(&st[0]) && is_lost(&st[1]),
        "statuses = {st:?}"
    );
    assert_eq!(
        st[1].err,
        "transaq: connection lost and not recovered within 20s: EOF"
    );

    let pwd_before = count_requests(&srv, RQ_PWD);
    let err = c.reconnect().await.unwrap_err();
    assert!(err.to_string().starts_with("login: "), "{err}");
    assert_eq!(count_requests(&srv, RQ_PWD), pwd_before + 1);
    assert!(srv.errors().is_empty(), "{:?}", srv.errors());
}

/// A dial function over a fixed list of servers: call `k` goes to `servers[min(k, len-1)]`.
fn server_seq_dial(servers: &[&Arc<Server>]) -> DialFn {
    let d: Vec<DialFn> = servers.iter().map(|s| s.dialer()).collect();
    let n = Arc::new(AtomicUsize::new(0));
    Arc::new(move |addr: String| {
        let k = n.fetch_add(1, Ordering::SeqCst).min(d.len() - 1);
        d[k](addr)
    })
}

/// A reconnect whose load fails detaches the new connection (Go sets `c.conn = nil`): later
/// requests fail with the non-transport "client is not connected" instead of using a
/// half-loaded session, subscribe is no longer refused as "being recovered", and the next
/// reconnect works.
#[tokio::test]
async fn reconnect_load_failure_detaches() {
    let first = Arc::new(new_startup_server());
    let mut broken = Server::new();
    broken.startup = vec![0xff]; // not a dictionary: the load fails
    let broken = Arc::new(broken);
    let good = Arc::new(new_startup_server());
    let c = Client::dial(config(server_seq_dial(&[&first, &broken, &good])))
        .await
        .expect("dial");

    let err = c.reconnect().await.unwrap_err();
    assert!(err.to_string().starts_with("load: "), "{err}");
    let err = c.poll().await.unwrap_err();
    assert!(matches!(err, Error::NotConnected), "{err:?}");
    assert_eq!(err.to_string(), "transaq: client is not connected");
    let err = c.subscribe_all_trades(&[sber()]).await.unwrap_err();
    assert_ne!(err.to_string(), "transaq: connection is being recovered");

    c.reconnect().await.expect("second reconnect");
    c.poll().await.expect("poll on the new session");
    assert_eq!(count_requests(&good, RQ_STARTUP), 1);
}

/// Review finding 1: `run` after a failed reconnect must not short-recover the half-loaded
/// new session (stale catalog, no subscriptions, reset accounts) and report it connected. It
/// ends at once with "client is not connected", without events and without a redial.
#[tokio::test(start_paused = true)]
async fn failed_reconnect_then_run_ends_not_connected() {
    let mut first = new_startup_server();
    first.snapshot = sec_new_record("SBER", 26);
    let first = Arc::new(first);
    let mut broken = Server::new();
    broken.startup = vec![0xff];
    let broken = Arc::new(broken);
    let mut good = new_startup_server();
    good.snapshot = sec_new_record("SBER", 27);
    let good = Arc::new(good);
    let c = Client::dial(config(server_seq_dial(&[&first, &broken, &good])))
        .await
        .expect("dial");
    c.subscribe_all_trades(&[sber()]).await.unwrap();
    c.reconnect().await.unwrap_err();

    let seen = Shared::default();
    let err = join(spawn_run(&c, &seen)).await.unwrap_err();
    assert!(matches!(err, Error::NotConnected), "{err:?}");
    assert!(statuses(&seen).is_empty(), "{:?}", statuses(&seen));
    assert!(good.requests().is_empty(), "{:?}", good.requests());
    assert_eq!(count_requests(&broken, RQ_RECOVER), 0);
    assert_eq!(count_requests(&broken, RQ_RELOGIN), 0);
}

/// Review finding 2: one recovery attempt (dial plus RQ_RELOGIN/RQ_RECOVER) is bounded by one
/// deadline, min(remaining window, 10 s), as Go's attempt context. The dial is refused for
/// 16 s, then takes 3.5 s and the server never answers RQ_RELOGIN: the restore gets only the
/// 0.5 s left of that attempt, so the client gives up at 21 s (the attempt ends at the window,
/// one 1 s pause, then the deadline check), not at 24.5 s. The last error is Go's
/// `context deadline exceeded`.
#[tokio::test(start_paused = true)]
async fn recovery_attempt_shares_one_deadline() {
    let mut first = new_startup_server();
    first.session_timeout = 20;
    let first = Arc::new(first);
    let second = Arc::new(new_startup_server());
    second.set_reply_delay(RQ_RELOGIN, Duration::from_secs(600));
    let d1 = first.dialer();
    let d2 = second.dialer();
    let n = Arc::new(AtomicUsize::new(0));
    let t0: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let dial: DialFn = Arc::new(move |addr: String| {
        if n.fetch_add(1, Ordering::SeqCst) == 0 {
            return d1(addr);
        }
        let start = *t0.lock().unwrap().get_or_insert_with(Instant::now);
        let d2 = d2.clone();
        Box::pin(async move {
            if start.elapsed() < Duration::from_secs(16) {
                return Err(io::Error::other("connection refused"));
            }
            tokio::time::sleep(Duration::from_millis(3500)).await;
            d2(addr).await
        })
    });
    let c = Client::dial(config(dial)).await.expect("dial");
    let seen = Shared::default();
    let task = spawn_run(&c, &seen);
    wait_for("a poll", || count_requests(&first, RQ_MAIN) >= 1).await;
    let start = Instant::now();
    first.drop_connections();
    let err = join(task).await.unwrap_err();
    let elapsed = start.elapsed();
    let Error::RecoveryTimeout { last, .. } = &err else {
        panic!("run = {err:?}, want RecoveryTimeout");
    };
    assert_eq!(last.to_string(), "context deadline exceeded");
    assert!(
        elapsed >= Duration::from_secs(20) && elapsed <= Duration::from_millis(21_100),
        "gave up after {elapsed:?}, want about 21 s"
    );
    assert_eq!(count_requests(&second, RQ_RELOGIN), 1);
}

/// A non-transport poll failure (an incorrect reply) ends `run` with that error: no
/// ServerStatus event and no redial.
#[tokio::test]
async fn non_transport_poll_error_ends_run() {
    let first = Arc::new(new_startup_server());
    let (dial, dials) = two_server_dial(&first, None, Arc::new(AtomicBool::new(false)));
    let c = Client::dial(config(dial)).await.expect("dial");
    // A reply with the request kind is an incorrect server response, not a lost link.
    first.handle(RQ_MAIN, |_| (0x01, Vec::new()));
    let seen = Shared::default();
    let err = join(spawn_run(&c, &seen)).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "incorrect server response: flags 0x1 type 0x5"
    );
    assert!(statuses(&seen).is_empty(), "{:?}", statuses(&seen));
    assert_eq!(dials.load(Ordering::SeqCst), 1, "no redial");
}

/// Review finding 3: `recovering` is set before the new session is installed. Here the
/// install waits behind an RQ_MAIN in flight on the old connection; a subscribe issued then
/// must be refused, not queued behind the install and sent to the new session with the secids
/// of the old catalog.
#[tokio::test(start_paused = true)]
async fn subscribe_refused_while_reconnect_installs() {
    let mut first = new_startup_server();
    first.snapshot = sec_new_record("SBER", 26);
    let first = Arc::new(first);
    let mut second = new_startup_server();
    second.snapshot = sec_new_record("SBER", 27);
    let second = Arc::new(second);
    let c = Client::dial(config(server_seq_dial(&[&first, &second])))
        .await
        .expect("dial");
    let polls = count_requests(&first, RQ_MAIN);
    first.set_reply_delay(RQ_MAIN, Duration::from_millis(500));
    let poller = {
        let c = c.clone();
        tokio::spawn(async move { c.poll().await })
    };
    wait_for("the slow poll", || count_requests(&first, RQ_MAIN) > polls).await;
    let reconnect = {
        let c = c.clone();
        tokio::spawn(async move { c.reconnect().await })
    };
    wait_for("the new login", || count_requests(&second, RQ_PWD) >= 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !poller.is_finished(),
        "the old poll must still be in flight"
    );
    let err = c.subscribe_all_trades(&[sber()]).await.unwrap_err();
    assert_eq!(err.to_string(), "transaq: connection is being recovered");
    let _ = poller.await.unwrap();
    reconnect.await.unwrap().expect("reconnect");
    assert!(
        subscribe_payloads(&second).is_empty(),
        "{:?}",
        subscribe_payloads(&second)
    );
    c.subscribe_all_trades(&[sber()]).await.unwrap();
    assert_eq!(subscribe_payloads(&second), ["001b002504"]);
}

/// Final review I2: `close` while `run` polls ends `run` at once with "client is closed": no
/// recovery, no redial and no ServerStatus event (before the fix `run` took the closed actor
/// for a lost link and redialed every second for the whole session window).
#[tokio::test(start_paused = true)]
async fn close_during_run_ends_run_without_recovery() {
    let first = Arc::new(new_startup_server());
    let (dial, dials) = two_server_dial(&first, None, Arc::new(AtomicBool::new(false)));
    let c = Client::dial(config(dial)).await.expect("dial");
    let seen = Shared::default();
    let task = spawn_run(&c, &seen);
    wait_for("two polls", || count_requests(&first, RQ_MAIN) >= 2).await;
    let start = Instant::now();
    c.close().await.unwrap();
    let err = join(task).await.unwrap_err();
    assert!(matches!(err, Error::ClientClosed), "{err:?}");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "run returned after {:?}",
        start.elapsed()
    );
    assert_eq!(dials.load(Ordering::SeqCst), 1, "no redial");
    assert!(statuses(&seen).is_empty(), "{:?}", statuses(&seen));
    assert_eq!(count_requests(&first, RQ_RELOGIN), 0);
}

/// Final review I2: `logout` while `run` polls ends `run` the same way.
#[tokio::test(start_paused = true)]
async fn logout_during_run_ends_run_without_recovery() {
    let first = Arc::new(new_startup_server());
    let (dial, dials) = two_server_dial(&first, None, Arc::new(AtomicBool::new(false)));
    let c = Client::dial(config(dial)).await.expect("dial");
    let seen = Shared::default();
    let task = spawn_run(&c, &seen);
    wait_for("two polls", || count_requests(&first, RQ_MAIN) >= 2).await;
    let start = Instant::now();
    c.logout().await.unwrap();
    let err = join(task).await.unwrap_err();
    assert!(matches!(err, Error::ClientClosed), "{err:?}");
    assert!(start.elapsed() < Duration::from_secs(1));
    assert_eq!(dials.load(Ordering::SeqCst), 1, "no redial");
    assert!(statuses(&seen).is_empty(), "{:?}", statuses(&seen));
    assert_eq!(first.logouts(), 1);
}

/// Final review I2: `close` during a short recovery stops it after the attempt in flight; `run`
/// returns "client is closed" without the connected=false status, and a later reconnect is
/// refused without dialing.
#[tokio::test(start_paused = true)]
async fn close_during_recovery_stops_redialing() {
    let first = Arc::new(new_startup_server());
    let (dial, dials) = two_server_dial(&first, None, Arc::new(AtomicBool::new(false)));
    let c = Client::dial(config(dial)).await.expect("dial");
    let seen = Shared::default();
    let task = spawn_run(&c, &seen);
    wait_for("a poll", || count_requests(&first, RQ_MAIN) >= 1).await;
    first.drop_connections();
    wait_for("two refused redials", || dials.load(Ordering::SeqCst) >= 3).await;
    let start = Instant::now();
    c.close().await.unwrap();
    let err = join(task).await.unwrap_err();
    assert!(matches!(err, Error::ClientClosed), "{err:?}");
    assert!(
        start.elapsed() <= Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    let n = dials.load(Ordering::SeqCst);
    assert!(n <= 4, "dials = {n}");
    let st = statuses(&seen);
    assert!(st.len() == 1 && is_recover(&st[0]), "statuses = {st:?}");
    let err = c.reconnect().await.unwrap_err();
    assert!(matches!(err, Error::ClientClosed), "{err:?}");
    assert_eq!(
        dials.load(Ordering::SeqCst),
        n,
        "reconnect after close must not dial"
    );
}

/// Final review I2 (ledger): a reconnect that fails at the load detaches the session while
/// `run` is in a short recovery. The recovery must stop at its next attempt instead of
/// redialing for the rest of the window: `run` reports connected=false and returns
/// `RecoveryTimeout` whose last error is "client is not connected".
#[tokio::test(start_paused = true)]
async fn detach_during_recovery_stops_redialing() {
    let first = Arc::new(new_startup_server());
    let mut broken = Server::new();
    broken.startup = vec![0xff]; // not a dictionary: the reconnect load fails
    let broken = Arc::new(broken);
    let d1 = first.dialer();
    let d2 = broken.dialer();
    let dials = Arc::new(AtomicUsize::new(0));
    let to_broken = Arc::new(AtomicBool::new(false));
    let dial: DialFn = {
        let dials = Arc::clone(&dials);
        let to_broken = Arc::clone(&to_broken);
        Arc::new(move |addr: String| {
            if dials.fetch_add(1, Ordering::SeqCst) == 0 {
                return d1(addr);
            }
            if to_broken.swap(false, Ordering::SeqCst) {
                return d2(addr);
            }
            Box::pin(async { Err(io::Error::other("connection refused")) })
        })
    };
    let c = Client::dial(config(dial)).await.expect("dial");
    let seen = Shared::default();
    let task = spawn_run(&c, &seen);
    wait_for("a poll", || count_requests(&first, RQ_MAIN) >= 1).await;
    first.drop_connections();
    wait_for("two refused redials", || dials.load(Ordering::SeqCst) >= 3).await;
    to_broken.store(true, Ordering::SeqCst);
    let err = c.reconnect().await.unwrap_err();
    assert!(err.to_string().starts_with("load: "), "{err}");
    let after_detach = dials.load(Ordering::SeqCst);
    let start = Instant::now();
    let err = join(task).await.unwrap_err();
    assert!(
        start.elapsed() <= Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    let Error::RecoveryTimeout { last, .. } = &err else {
        panic!("run = {err:?}, want RecoveryTimeout");
    };
    assert!(matches!(**last, Error::NotConnected), "{last:?}");
    assert_eq!(
        dials.load(Ordering::SeqCst),
        after_detach,
        "no redial after the detach"
    );
    let st = statuses(&seen);
    assert!(
        st.len() == 2 && is_recover(&st[0]) && is_lost(&st[1]),
        "statuses = {st:?}"
    );
}

/// Final review I3: a reconnect whose caller is dropped mid-load (here by a timeout while the
/// new session's RQ_TIME is slow) still completes in the background, so the client never stays
/// "being recovered": afterwards subscribe works on the new session.
#[tokio::test(start_paused = true)]
async fn dropped_reconnect_does_not_leave_client_recovering() {
    let mut first = new_startup_server();
    first.snapshot = sec_new_record("SBER", 26);
    let first = Arc::new(first);
    let mut second = new_startup_server();
    second.snapshot = sec_new_record("SBER", 27);
    let second = Arc::new(second);
    second.set_reply_delay(RQ_TIME, Duration::from_millis(300));
    let c = Client::dial(config(server_seq_dial(&[&first, &second])))
        .await
        .expect("dial");
    let r = tokio::time::timeout(Duration::from_millis(100), c.reconnect()).await;
    assert!(r.is_err(), "the caller must be dropped mid-reconnect");
    tokio::time::sleep(Duration::from_secs(1)).await;
    c.subscribe_all_trades(&[sber()])
        .await
        .expect("subscribe after the dropped reconnect");
    assert_eq!(subscribe_payloads(&second), ["001b002504"]);
    c.poll().await.expect("poll on the new session");
}
