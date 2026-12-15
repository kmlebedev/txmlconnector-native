//! Tests of the data methods of `Client`: history, ticks, secinfo, positions and limits,
//! portfolios, margin, news and options (ports of the non-Connector tests of
//! `client_history_test.go`, `client_ticks*_test.go`, `client_secinfo_test.go`,
//! `client_limits_test.go`, `client_portfolio_test.go`, `client_margin_test.go`,
//! `client_news*_test.go` and `client_positions_test.go`).
//!
//! The tests of Go that only reach internals (`tick_parse_negatives`,
//! `max_buy_sell_formula_points`, `margin_snapshot_includes_rate`, `cross_unknown_rate_fails`)
//! are unit tests next to the code (`src/client/{ticks,margin}.rs`). The Connector/XML tests
//! belong to the golden parity task.
//!
//! Everything runs against the in-process test server: no network.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use txmlconnector_native::model::{
    Decimal, Event, MarketOrd, MaxBuySell, McPortfolioRequest, NewsBody, OptionsRequest, Symbol,
    Tick, Timestamp,
};
use txmlconnector_native::testserver::{REPLY_FLAGS, Server};
use txmlconnector_native::{
    Client, ClientConfig, DialFn, Error, HistoryRequest, RunOptions, TickRequest,
};

use common::{
    TEST_LOGIN, TEST_PASSWORD, client_snapshot, count_requests, fixture, now_secs, pack_uint,
    sec_new_record, tail_client,
};

const RQ_MAIN: u8 = 5;
const RQ_SEC_SPEC: u8 = 15;
const RQ_CLIENT_HOLDINGS: u8 = 42;
const RQ_CLIENT_LIMITS: u8 = 43;
const RQ_GET_NEWS: u8 = 73;
const RQ_TICKS: u8 = 13;
const RQ_SUBSCRIBE_TICKS: u8 = 120;
const RQ_HISTORY_EXT: u8 = 148;
const RQ_OPTION_FAMILIES: u8 = 149;
const RQ_CERTAIN_OPTIONS: u8 = 151;
const RQ_INQUIRE_UT: u8 = 152;
const RQ_FAMILY_STRIKES: u8 = 153;
const WAIT: Duration = Duration::from_secs(20);

fn sber() -> Symbol {
    Symbol::new("TQBR", "SBER")
}

fn config(dial: DialFn) -> ClientConfig {
    let mut cfg = ClientConfig::default();
    cfg.address = "testserver:0".into();
    cfg.login = TEST_LOGIN.into();
    cfg.password = TEST_PASSWORD.into();
    cfg.dial = Some(dial);
    cfg
}

/// A server with the demo dictionaries and the given load snapshot (Go `newRunServer` plus
/// `srv.Snapshot = ...`); `f` configures it before it is shared.
fn server(snapshot: Vec<u8>, f: impl FnOnce(&mut Server)) -> Arc<Server> {
    let mut srv = Server::new();
    srv.startup = fixture("records/testdata/startup-demo.hex");
    srv.snapshot = if snapshot.is_empty() {
        fixture("records/testdata/main1-demo.hex.gz")
    } else {
        snapshot
    };
    f(&mut srv);
    Arc::new(srv)
}

async fn dial(srv: &Arc<Server>) -> Client {
    Client::dial(config(srv.dialer())).await.expect("dial")
}

/// Dials and keeps every event of the load stream (Go: the callbacks before the first
/// `<server_status>`).
async fn dial_capture(srv: &Arc<Server>) -> (Client, Vec<Event>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let mut cfg = config(srv.dialer());
    cfg.on_load_event = Some(Arc::new(move |events: &[Event]| {
        sink.lock().unwrap().extend_from_slice(events);
    }));
    let c = Client::dial(cfg).await.expect("dial");
    let events = seen.lock().unwrap().clone();
    (c, events)
}

/// Runs the client in the background, discarding nothing: the events go to the returned list.
fn spawn_run(
    c: &Client,
) -> (
    tokio::task::JoinHandle<txmlconnector_native::Result<()>>,
    Arc<Mutex<Vec<Event>>>,
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let c = c.clone();
    let task = tokio::spawn(async move {
        c.run(
            RunOptions::with_rq_delay(Duration::from_millis(10)),
            move |events| {
                sink.lock().unwrap().extend(events);
                Ok(())
            },
        )
        .await
    });
    (task, seen)
}

async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !cond() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn history(
    c: &Client,
    req: HistoryRequest,
) -> txmlconnector_native::Result<txmlconnector_native::model::Candles> {
    tokio::time::timeout(WAIT, c.history(req))
        .await
        .expect("history did not return")
}

fn history_req(period: u8, count: u16) -> HistoryRequest {
    let mut req = HistoryRequest::new(sber(), period, count);
    req.reset = true;
    req
}

/// The UTC unix seconds of a 2026-11-04 time.
fn nov4(h: u32, m: u32) -> i64 {
    Timestamp::from_civil(2026, 11, 4, h, m, 0, 0).unix_seconds()
}

/// A dial function: the first call goes to `first`, every later one (a reconnect) to `second`.
fn first_then_second(first: &Arc<Server>, second: &Arc<Server>) -> DialFn {
    let (d1, d2) = (first.dialer(), second.dialer());
    let connects = Arc::new(AtomicUsize::new(0));
    Arc::new(move |addr: String| {
        if connects.fetch_add(1, Ordering::SeqCst) == 0 {
            d1(addr)
        } else {
            d2(addr)
        }
    })
}

fn hex_of(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn payloads(srv: &Server, typ: u8) -> Vec<String> {
    srv.requests()
        .into_iter()
        .filter(|r| r.typ == typ)
        .map(|r| hex_of(&r.payload))
        .collect()
}

fn non_main_requests(srv: &Server) -> usize {
    srv.requests().iter().filter(|r| r.typ != RQ_MAIN).count()
}

// ---------------------------------------------------------------------------------------------
// History.

fn history_parts() -> Vec<Vec<u8>> {
    vec![
        fixture("records/testdata/candles-part1-inject.hex"),
        fixture("records/testdata/candles-part2-inject.hex"),
    ]
}

/// The multipart rule: status 2 parts are collected until status != 2, then `history` returns
/// one chronological `Candles`, and `run` does not emit the parts as events.
#[tokio::test]
async fn history_collects_parts() {
    let srv = server(Vec::new(), |s| s.history_parts = history_parts());
    let c = dial(&srv).await;
    let (run, seen) = spawn_run(&c);
    let candles = history(&c, history_req(1, 2)).await.expect("history");
    assert_eq!(candles.status, 1);
    assert_eq!(candles.items.len(), 2);
    assert_eq!(candles.sec_id, 26);
    assert_eq!(candles.period, 1);
    assert_eq!(candles.symbol, sber());
    // The DLL shows 18:43 and 18:44 on its wall clock (MSK).
    assert_eq!(candles.items[0].time.unix_seconds(), nov4(15, 43));
    assert_eq!(candles.items[1].time.unix_seconds(), nov4(15, 44));
    // candles-multipart-dll.xml.
    let want = [
        (29142, 29139, 29143, 29136, 1173),
        (29146, 29146, 29146, 29141, 1187),
    ];
    for (item, (open, close, high, low, volume)) in candles.items.iter().zip(want) {
        assert_eq!(item.open, Decimal::new(open, 2));
        assert_eq!(item.close, Decimal::new(close, 2));
        assert_eq!(item.high, Decimal::new(high, 2));
        assert_eq!(item.low, Decimal::new(low, 2));
        assert_eq!(item.volume, volume);
    }
    assert_eq!(candles.zone_bias, -180 * 60 * 1_000_000_000);
    let request = srv
        .requests()
        .into_iter()
        .find(|r| r.typ == RQ_HISTORY_EXT)
        .expect("RQ_HISTORY_EXT");
    // B reset, W secid, W board, B period, W count, L -1, L 0.
    assert_eq!(hex_of(&request.payload), "01001a00250100021800");
    run.abort();
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .all(|e| !matches!(e, Event::Candles(_))),
        "run emitted a candles part"
    );
    assert!(srv.errors().is_empty(), "{:?}", srv.errors());
}

/// The staging case of 2026-12-15: both parts of one series arrive as two R_HISTORY records in
/// one RQ_MAIN payload. `history` must collect them like separate replies and keep the session.
#[tokio::test]
async fn history_concatenated_parts() {
    let srv = server(Vec::new(), |s| {
        s.history_parts = vec![history_parts().concat()]
    });
    let c = dial(&srv).await;
    let (run, _) = spawn_run(&c);
    let candles = history(&c, history_req(1, 2)).await.expect("history");
    assert_eq!(candles.status, 1);
    assert_eq!(candles.items.len(), 2);
    assert_eq!(candles.items[0].time.unix_seconds(), nov4(15, 43));
    assert_eq!(candles.items[1].time.unix_seconds(), nov4(15, 44));
    assert!(
        !run.is_finished(),
        "run stopped on the concatenated payload"
    );
    run.abort();
    assert!(srv.errors().is_empty(), "{:?}", srv.errors());
}

/// The P1 regression through the real path: one 10-candle part comes out 18:35..18:44 (MSK).
#[tokio::test]
async fn history_single_part_order() {
    let srv = server(Vec::new(), |s| {
        s.history_parts = vec![fixture("records/testdata/candles-live.hex.gz")]
    });
    let c = dial(&srv).await;
    let (run, _) = spawn_run(&c);
    let candles = history(&c, history_req(1, 10)).await.expect("history");
    assert_eq!(candles.items.len(), 10);
    assert_eq!(candles.items[0].time.unix_seconds(), nov4(15, 35));
    assert_eq!(candles.items[9].time.unix_seconds(), nov4(15, 44));
    for pair in candles.items.windows(2) {
        assert!(pair[0].time.unix_seconds() < pair[1].time.unix_seconds());
    }
    run.abort();
}

/// A relogin resets the history state and wakes the waiting `history` with an error instead of
/// leaving it until the caller gives up (Go calls `failHistoryParts`; here the public
/// `reconnect` does it).
#[tokio::test]
async fn history_wakes_on_recovery() {
    // No history parts: the collection never completes.
    let srv = server(Vec::new(), |_| {});
    let c = dial(&srv).await;
    let handle = c.start_history(history_req(1, 2));
    // The collector is registered before the request is sent.
    wait_for("RQ_HISTORY_EXT", || {
        count_requests(&srv, RQ_HISTORY_EXT) > 0
    })
    .await;
    c.reconnect().await.expect("reconnect");
    let err = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("history did not wake on the recovery reset")
        .expect("history task panicked")
        .expect_err("a reset collection has no candles");
    assert!(matches!(err, Error::Recovered), "{err:?}");
    assert_eq!(err.to_string(), "transaq: connection was recovered");
    // The session works afterwards.
    c.poll().await.expect("poll after reconnect");
}

/// Go `TestHistoryConcurrencyLimit`: `history_concurrency` bounds the requests in flight; a
/// call over the limit waits for a slot before it sends RQ_HISTORY_EXT.
#[tokio::test]
async fn history_concurrency_limit() {
    let srv = server(Vec::new(), |s| s.history_parts = history_parts());
    let mut cfg = config(srv.dialer());
    cfg.history_concurrency = 1;
    let c = Client::dial(cfg).await.expect("dial");
    let sent = || count_requests(&srv, RQ_HISTORY_EXT);

    // Nothing polls yet, so the first request keeps its slot.
    let first = c.start_history(history_req(1, 2));
    wait_for("first RQ_HISTORY_EXT", || sent() == 1).await;

    // A call given up while it waits for a slot sends nothing.
    let short = tokio::time::timeout(Duration::from_millis(50), c.history(history_req(3, 1))).await;
    assert!(
        short.is_err(),
        "history over the limit did not wait: {short:?}"
    );

    // Another series waits for the slot instead of sending at once.
    let second = c.start_history(history_req(2, 1));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(sent(), 1, "RQ_HISTORY_EXT sent while the only slot is busy");

    // Run delivers the first series; its slot goes to the waiting call.
    let (run, _) = spawn_run(&c);
    let candles = tokio::time::timeout(WAIT, first)
        .await
        .expect("first history did not finish")
        .expect("first history task panicked")
        .expect("first history");
    assert_eq!(candles.items.len(), 2);
    wait_for("second RQ_HISTORY_EXT", || sent() == 2).await;
    second.abort();
    run.abort();
}

/// `history` repeatedly while `run` polls: nothing deadlocks and every request completes.
#[tokio::test]
async fn history_catalog_race() {
    let srv = server(Vec::new(), |s| s.history_parts = history_parts());
    let c = dial(&srv).await;
    let (run, _) = spawn_run(&c);
    for i in 0..10 {
        let candles = history(&c, history_req(1, 2))
            .await
            .unwrap_or_else(|e| panic!("history {i}: {e}"));
        assert_eq!(candles.items.len(), 2, "history {i}");
    }
    run.abort();
}

/// The same key may not be requested twice at once, and a closed client wakes the waiter.
#[tokio::test]
async fn history_busy_and_close() {
    let srv = server(Vec::new(), |_| {});
    let c = dial(&srv).await;
    let first = c.start_history(history_req(1, 2));
    wait_for("RQ_HISTORY_EXT", || {
        count_requests(&srv, RQ_HISTORY_EXT) > 0
    })
    .await;
    let err = c.history(history_req(1, 2)).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "transaq: history request is already in flight"
    );
    // Another period is another key.
    let other = c.start_history(history_req(2, 2));
    wait_for("second RQ_HISTORY_EXT", || {
        count_requests(&srv, RQ_HISTORY_EXT) > 1
    })
    .await;
    c.close().await.unwrap();
    for handle in [first, other] {
        let err = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("close did not wake the history waiter")
            .unwrap()
            .unwrap_err();
        assert!(matches!(err, Error::ClientClosed), "{err:?}");
        assert_eq!(err.to_string(), "transaq: client is closed");
    }
}

/// An unknown security fails before anything is sent; a refused request frees the key.
#[tokio::test]
async fn history_unknown_security_and_failed_request() {
    let srv = server(Vec::new(), |_| {});
    let c = dial(&srv).await;
    let mut req = history_req(1, 2);
    req.symbol = Symbol::new("TQBR", "NOPE");
    let err = c.history(req).await.unwrap_err();
    assert_eq!(err.to_string(), "transaq: unknown security TQBR:NOPE");
    assert_eq!(count_requests(&srv, RQ_HISTORY_EXT), 0);
    // A failing exchange removes the collector: the next call is not "already in flight".
    srv.reject(RQ_HISTORY_EXT);
    assert!(c.history(history_req(1, 2)).await.is_err());
    let err = c.history(history_req(1, 2)).await.unwrap_err();
    assert!(!err.to_string().contains("already in flight"), "{err}");
}

/// Aborting the handle of `start_history` never cancels the exchange in flight (R12): the
/// session stays in sync and the key is free again.
#[tokio::test]
async fn start_history_abort_keeps_session_in_sync() {
    let srv = server(Vec::new(), |s| s.history_parts = history_parts());
    srv.set_reply_delay(RQ_HISTORY_EXT, Duration::from_millis(150));
    let c = dial(&srv).await;
    let handle = c.start_history(history_req(1, 2));
    wait_for("RQ_HISTORY_EXT", || {
        count_requests(&srv, RQ_HISTORY_EXT) > 0
    })
    .await;
    handle.abort();
    let _ = handle.await;
    // The exchange still completes inside the session task, so the next request gets its own
    // reply, not the late one of the aborted call. The server still delivers the two parts of
    // the aborted request: nobody waits for them any more, so they are dropped. (As in Go, such
    // stale parts would complete the next request of the same series if they were still
    // queued.)
    for _ in 0..2 {
        c.poll().await.expect("poll after abort");
    }
    assert_eq!(count_requests(&srv, RQ_HISTORY_EXT), 1);
    let (run, _) = spawn_run(&c);
    let candles = history(&c, history_req(1, 2))
        .await
        .expect("history after abort");
    assert_eq!(candles.items.len(), 2);
    run.abort();
    assert!(srv.errors().is_empty(), "{:?}", srv.errors());
}

// ---------------------------------------------------------------------------------------------
// Ticks.

/// One tick of an RQ_MAIN 0x5a record (all values non-negative).
#[allow(clippy::too_many_arguments)]
fn tick(
    sec_id: u16,
    board: u16,
    trade_no: u64,
    time: u64,
    price: u64,
    volume: u64,
    period: u8,
    buy_sell: u8,
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(sec_id.to_be_bytes());
    out.extend(board.to_be_bytes());
    out.extend(pack_uint(trade_no));
    out.extend(pack_uint(time));
    out.extend(pack_uint(price));
    out.extend(pack_uint(volume));
    out.push(period);
    out.push(buy_sell);
    out.extend(pack_uint(0));
    out.extend(pack_uint(0));
    out
}

/// A 0x5a record: the ticks, then the 0xffff terminator (the record has no size prefix).
fn tick_record(ticks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0x5a];
    for t in ticks {
        out.extend(t);
    }
    out.extend([0xff, 0xff]);
    out
}

fn ticks_of(events: &[Event]) -> Vec<Tick> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Ticks(t) => Some(t.items.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// Two ticks in one 0x5a record: tradeno and time are cumulative deltas.
#[tokio::test]
async fn tick_accumulation_batch() {
    let record = tick_record(&[
        tick(26, 37, 100, 1_793_865_395, 29045, 45, b'N', b'B'),
        tick(26, 37, 1, 1, 29050, 10, b'N', b'S'),
    ]);
    let srv = server([client_snapshot(), record].concat(), |_| {});
    let (_c, events) = dial_capture(&srv).await;
    let batches: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, Event::Ticks(_)))
        .collect();
    assert_eq!(batches.len(), 1, "one Ticks batch per record: {events:?}");
    let ticks = ticks_of(&events);
    assert_eq!(ticks.len(), 2);
    assert_eq!(ticks[0].trade_no, 100);
    assert_eq!(ticks[1].trade_no, 101);
    // 05.11.2026 07:56:35 and :36.
    assert_eq!(ticks[0].time.unix_seconds(), 1_793_865_395);
    assert_eq!(ticks[1].time.unix_seconds(), 1_793_865_396);
    assert_eq!(ticks[0].symbol, sber());
    assert_eq!(ticks[0].board, "TQBR");
    assert_eq!((ticks[0].quantity, ticks[1].quantity), (45, 10));
    assert_eq!((ticks[0].buy_sell, ticks[1].buy_sell), (b'B', b'S'));
    assert_eq!(ticks[0].price.scale, 2);
}

/// Zero accumulated time is replaced by the start of the current UTC day (D: FUN_18017c360),
/// not 1970.
#[tokio::test]
async fn tick_zero_time_fallback() {
    let record = tick_record(&[tick(26, 37, 100, 0, 29045, 1, b'N', b'B')]);
    let srv = server([client_snapshot(), record].concat(), |_| {});
    let before = now_secs().div_euclid(86_400) * 86_400;
    let (_c, events) = dial_capture(&srv).await;
    let after = now_secs().div_euclid(86_400) * 86_400;
    let ticks = ticks_of(&events);
    assert_eq!(ticks.len(), 1);
    let got = ticks[0].time.unix_seconds();
    assert!(
        got == before || got == after,
        "{got} not in {before}/{after}"
    );
}

/// S rejects a security that is not in the catalog: nothing is sent.
#[tokio::test]
async fn subscribe_ticks_wrong_sec_id() {
    let srv = server(client_snapshot(), |_| {});
    let c = dial(&srv).await;
    for sym in [Symbol::new("TQBR", "NOPE"), Symbol::new("", "SBER")] {
        let err = c
            .subscribe_ticks(true, &[TickRequest::new(sym.clone(), 0)])
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
        assert_eq!(err.to_string(), format!("transaq: unknown security {sym}"));
    }
    assert_eq!(count_requests(&srv, RQ_SUBSCRIBE_TICKS), 0);
}

/// The client never sends the legacy RQ_TICKS (13) polling request on subscribe or poll.
#[tokio::test]
async fn subscribe_ticks_no_rq_ticks() {
    let srv = server(client_snapshot(), |_| {});
    srv.handle(RQ_TICKS, |_| (REPLY_FLAGS, Vec::new()));
    let c = dial(&srv).await;
    c.subscribe_ticks(true, &[TickRequest::new(sber(), 0)])
        .await
        .expect("subscribe_ticks");
    for _ in 0..3 {
        c.poll().await.expect("poll");
    }
    assert_eq!(count_requests(&srv, RQ_TICKS), 0);
    assert_eq!(count_requests(&srv, RQ_SUBSCRIBE_TICKS), 1);
}

/// The S payload mirrors the list in reverse order: filter, then {W secid, W board, G tradeno}
/// for each security.
#[tokio::test]
async fn subscribe_ticks_multi_security() {
    let snapshot = [client_snapshot(), sec_new_record("GAZP", 27)].concat();
    let srv = server(snapshot, |_| {});
    let c = dial(&srv).await;
    c.subscribe_ticks(
        true,
        &[
            TickRequest::new(sber(), 0),
            TickRequest::new(Symbol::new("TQBR", "GAZP"), 0),
        ],
    )
    .await
    .expect("subscribe_ticks");
    assert_eq!(
        payloads(&srv, RQ_SUBSCRIBE_TICKS),
        ["01001b002500001a002500"]
    );
}

/// The S subscribe_ticks payload is B filter then {W secid, W board, G tradeno}; no securities
/// send the filter byte only.
#[tokio::test]
async fn subscribe_ticks_s_form() {
    let srv = server(client_snapshot(), |_| {});
    let c = dial(&srv).await;
    c.subscribe_ticks(true, &[TickRequest::new(sber(), 0)])
        .await
        .expect("subscribe_ticks");
    c.subscribe_ticks(false, &[]).await.expect("empty");
    assert_eq!(payloads(&srv, RQ_SUBSCRIBE_TICKS), ["01001a002500", "00"]);
}

/// The RQ_TICKS direct reply path (D format, I semantics until the live capture).
#[tokio::test]
async fn poll_ticks() {
    let mut reply = Vec::new();
    for (trade_no, time, price, volume) in [(0, 29_896_980, 291_420, 10), (1, 1, 10, 20)] {
        reply.extend(26u16.to_be_bytes());
        reply.extend(37u16.to_be_bytes());
        reply.extend(pack_uint(trade_no));
        reply.extend(pack_uint(time));
        reply.extend(pack_uint(price));
        reply.push(1);
        reply.extend(pack_uint(volume));
    }
    reply.extend([0xff, 0xff]);
    let srv = server(Vec::new(), |s| s.ticks_reply = reply);
    let c = dial(&srv).await;
    let ticks = c
        .poll_ticks(true, &[TickRequest::new(sber(), 0)])
        .await
        .expect("poll_ticks");
    assert_eq!(ticks.len(), 2);
    assert_eq!(ticks[0].symbol, sber());
    assert_eq!(ticks[0].trade_no, 0);
    assert_eq!(ticks[0].quantity, 10);
    // tradeno and price accumulate (I).
    assert_eq!(ticks[1].trade_no, 1);
    assert_eq!(ticks[1].price, Decimal::new(291_430, 2));
    assert_eq!(payloads(&srv, RQ_TICKS), ["01001a002500"]);
}

// ---------------------------------------------------------------------------------------------
// Securities info.

fn spec_server() -> Arc<Server> {
    server(Vec::new(), |s| {
        s.sec_spec = fixture("testdata/secinfo-live.hex.gz")
    })
}

/// The subscribe sends RQ_SEC_SPEC (W secid list) itself, the reply fills the cache and
/// `securities_info` answers from it without any request.
#[tokio::test]
async fn securities_info_from_spec_cache() {
    let srv = spec_server();
    let c = dial(&srv).await;
    c.subscribe_all_trades(&[sber()]).await.expect("subscribe");
    assert_eq!(payloads(&srv, RQ_SEC_SPEC), ["001a"]);
    let before = srv.requests().len();
    let infos = c.securities_info(&[sber()]).expect("securities_info");
    assert_eq!(infos.len(), 1);
    // secinfo-dll.xml: the DLL <sec_info> of SBER.
    let info = &infos[0];
    assert_eq!(info.sec_id, 26);
    assert_eq!(info.sec_name, "Сбербанк России ПАО ао");
    assert_eq!(info.sec_code, "SBER");
    assert_eq!(info.market, 1);
    assert_eq!(info.face_value, Some(Decimal::new(300, 2)));
    assert_eq!(info.isin, "RU0009029540");
    assert_eq!(info.currency_id, "RUB");
    assert_eq!(
        srv.requests().len(),
        before,
        "securities_info sends nothing"
    );
    // Not subscribed: no spec.
    let err = c
        .securities_info(&[Symbol::new("TQBR", "GAZP")])
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "transaq: sec spec for TQBR:GAZP is not loaded"
    );
    let err = c
        .securities_info(&[Symbol::new("TQBR", "NOPE")])
        .unwrap_err();
    assert_eq!(err.to_string(), "transaq: unknown security TQBR:NOPE");
}

/// RQ_SEC_SPEC is sent only after a successful subscribe, never on unsubscribe (S r11).
#[tokio::test]
async fn subscribe_does_not_request_spec_on_unsubscribe() {
    let srv = spec_server();
    let c = dial(&srv).await;
    c.subscribe_all_trades(&[sber()]).await.expect("subscribe");
    let after_subscribe = count_requests(&srv, RQ_SEC_SPEC);
    assert!(after_subscribe > 0, "subscribe did not send RQ_SEC_SPEC");
    c.unsubscribe_all_trades(&[sber()])
        .await
        .expect("unsubscribe");
    assert_eq!(count_requests(&srv, RQ_SEC_SPEC), after_subscribe);
}

/// A failed best-effort spec refresh does not fail the subscribe and does not corrupt the
/// subscription state.
#[tokio::test]
async fn spec_error_keeps_subscription() {
    let srv = server(Vec::new(), |s| s.sec_spec_error = true);
    let c = dial(&srv).await;
    c.subscribe_all_trades(&[sber()])
        .await
        .expect("subscribe with a failing spec refresh");
    c.unsubscribe_all_trades(&[sber()])
        .await
        .expect("unsubscribe after a failing spec refresh");
}

/// The session-local secids change on relogin, so the spec cache is refetched after the
/// resubscribe.
#[tokio::test]
async fn spec_refetched_on_reconnect() {
    let first = spec_server();
    let second = spec_server();
    let dial_fn = first_then_second(&first, &second);
    let c = Client::dial(config(dial_fn)).await.expect("dial");
    c.subscribe_all_trades(&[sber()]).await.expect("subscribe");
    c.reconnect().await.expect("reconnect");
    assert!(
        payloads(&second, RQ_SEC_SPEC).contains(&"001a".to_owned()),
        "reconnect did not refetch RQ_SEC_SPEC from the new session"
    );
    c.securities_info(&[sber()])
        .expect("securities_info after reconnect");
}

// ---------------------------------------------------------------------------------------------
// Positions and limits.

/// An unknown client code fails before any request.
#[tokio::test]
async fn client_limits_unknown_client() {
    let srv = server(Vec::new(), |_| {});
    let c = dial(&srv).await;
    let err = c.client_limits("NOPE").await.unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    assert_eq!(err.to_string(), "transaq: unknown client \"NOPE\"");
    assert_eq!(count_requests(&srv, RQ_CLIENT_LIMITS), 0);
    let err = c.forts_positions("NOPE").await.unwrap_err();
    assert_eq!(err.to_string(), "transaq: unknown client \"NOPE\"");
    assert_eq!(count_requests(&srv, RQ_CLIENT_HOLDINGS), 0);
}

/// The D+O limits request (one packed L client id) and the decoded reply of the synthetic
/// server (the typed part of `TestClientLimitsCommand`).
#[tokio::test]
async fn client_limits_request_and_decode() {
    let srv = server(client_snapshot(), |_| {});
    srv.handle(RQ_CLIENT_LIMITS, |payload| {
        let mut reply = payload.to_vec();
        for v in [100u64, 200, 300, 400] {
            reply.extend(pack_uint(v));
        }
        reply.extend(7u16.to_be_bytes());
        reply.extend(pack_uint(1_234_567));
        for i in 0..15u64 {
            reply.extend(pack_uint((i + 1) * 100));
        }
        reply.push(0x18); // L -1
        (REPLY_FLAGS, reply)
    });
    let c = dial(&srv).await;
    let limits = c.client_limits("TESTCLIEN").await.expect("client_limits");
    assert_eq!(limits.client, "TESTCLIEN");
    assert_eq!(limits.cbp_limit, Decimal::new(100, 2));
    assert_eq!(limits.coverage, 7);
    assert_eq!(limits.liquidity_c, Decimal::new(1_234_567, 5));
    assert_eq!(limits.profit, Decimal::new(100, 2));
    assert_eq!(limits.money_free, Decimal::new(400, 2));
    let sent = payloads(&srv, RQ_CLIENT_LIMITS);
    assert_eq!(sent, [hex_of(&pack_uint(tail_client().0))]);
}

/// The FORTS reply of RQ_CLIENT_HOLDINGS with the numeric client id of the session account (the
/// typed part of `TestPositionsMatchDLL`; the security is not in this catalog, so the position
/// has no code and the money keeps the FORTS market).
#[tokio::test]
async fn forts_positions_from_holdings_reply() {
    let inject = fixture("records/testdata/position-forts-inject.hex");
    let mut reply = inject[..8].to_vec();
    reply.extend(pack_uint(tail_client().0));
    reply.extend(&inject[11..]);
    let srv = server(client_snapshot(), |_| {});
    srv.handle(RQ_CLIENT_HOLDINGS, move |_| (REPLY_FLAGS, reply.clone()));
    let c = dial(&srv).await;
    let (positions, money) = c.forts_positions("TESTCLIEN").await.expect("positions");
    assert_eq!(positions.len(), 1);
    let p = &positions[0];
    assert_eq!(p.client, "");
    assert_eq!(p.sec_id, 20583);
    assert_eq!(
        (p.start_net, p.open_buys, p.open_sells, p.total_net),
        (100, 500, 600, 400)
    );
    assert_eq!((p.today_buy, p.today_sell), (200, 300));
    assert_eq!(p.opt_margin, Decimal::default());
    assert_eq!(p.var_margin, Decimal::new(700, 2));
    let money = money.expect("forts money");
    assert_eq!(money.client, "TESTCLIEN");
    assert_eq!(money.market, 4);
    assert_eq!(money.short_name, "Деньги FORTS");
    assert_eq!(money.var_margin, Decimal::new(700, 2));
}

// ---------------------------------------------------------------------------------------------
// Portfolios.

/// The layouts the RE doc marks I return the explicit error, never fabricated data.
#[tokio::test]
async fn portfolio_layouts_are_explicit_i() {
    let srv = server(client_snapshot(), |_| {});
    let c = dial(&srv).await;
    let mut errs = Vec::new();
    errs.push(("get_portfolio", c.portfolio_tplus("TESTCLIEN").await.err()));
    errs.push((
        "get_portfolio_mct",
        c.portfolio_mct("TESTCLIEN").await.err(),
    ));
    let mut req = McPortfolioRequest::default();
    req.client = "TESTCLIEN".into();
    errs.push(("get_mc_portfolio", c.mc_portfolio(req).await.err()));
    errs.push((
        "get_united_portfolio",
        c.united_portfolio("TESTCLIEN", "TESTUNION").await.err(),
    ));
    errs.push((
        "get_united_equity",
        c.united_equity("TESTUNION").await.err(),
    ));
    errs.push(("get_united_go", c.united_go("TESTUNION").await.err()));
    for (name, err) in errs {
        let err = err.unwrap_or_else(|| panic!("{name} succeeded"));
        assert_eq!(
            err.to_string(),
            format!("transaq: {name} layout not recovered (I)")
        );
    }
}

/// Without a money store nothing is fabricated and nothing is sent.
#[tokio::test]
async fn portfolio_no_data() {
    let srv = server(Vec::new(), |_| {});
    let c = dial(&srv).await;
    assert!(c.money_positions().is_empty());
    let before = non_main_requests(&srv);
    assert!(c.portfolio_tplus("TESTCLIEN").await.is_err());
    assert!(c.mc_portfolio(McPortfolioRequest::default()).await.is_err());
    assert_eq!(non_main_requests(&srv), before, "no request is sent");
}

// ---------------------------------------------------------------------------------------------
// Margin.

/// The O store of margin-inject.hex (client TESTCLIEN, money 300 000 RUB, SBER 1000, R_SEC_RATE
// 29146) plus the SBER catalog identity.
fn margin_snapshot() -> Vec<u8> {
    [
        sec_new_record("SBER", 26),
        fixture("records/testdata/margin-inject.hex"),
    ]
    .concat()
}

/// The margin store with every R_CLN_NEW patched to type 4 (MCT, margin.md O).
fn mct_snapshot() -> Vec<u8> {
    let mut raw = margin_snapshot();
    let needle = b"TESTLOGIN\0";
    let at = raw
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("the login in R_CLN_NEW");
    // Right after the login: the market byte, then the client type.
    let type_at = at + needle.len() + 1;
    assert_eq!(raw[type_at], 2, "the O client has type 2");
    raw[type_at] = 4;
    raw
}

fn row(max_buy: i64, max_sell: i64) -> MaxBuySell {
    let mut r = MaxBuySell::default();
    r.sec_id = 26;
    r.market = 1;
    r.sec_code = "SBER".into();
    r.max_buy = max_buy;
    r.max_sell = max_sell;
    r
}

/// The values of margin-dll.xml: both max-buy/sell forms are a local render (no request).
#[tokio::test]
async fn margin_matches_dll_values() {
    let srv = server(margin_snapshot(), |_| {});
    let c = dial(&srv).await;
    let before = non_main_requests(&srv);
    let tplus = c
        .max_buy_sell_tplus("TESTCLIEN", &[sber()])
        .expect("max_buy_sell_tplus");
    assert_eq!(tplus, [row(13210, 15210)]);
    let plain = c
        .max_buy_sell("TESTCLIEN", "", &[sber()])
        .expect("max_buy_sell");
    assert_eq!(plain, [row(13210, 15210)]);
    assert_eq!(
        non_main_requests(&srv),
        before,
        "local render sends nothing"
    );
}

/// The permissions form from the store; the false/0.00 values are the honest I fallback (the
/// O fixture has true/14.28), marketable comes from the R_SEC_MKT_PERMIT bit (O).
#[tokio::test]
async fn cln_sec_permissions_stored_form_i() {
    let srv = server(margin_snapshot(), |_| {});
    let c = dial(&srv).await;
    // One complete R_SEC_MKT_PERMIT record flips marketable.
    srv.queue_main(vec![0x0e, 0x00, 0x1a, 0x01]);
    c.poll().await.expect("poll");
    let perm = c
        .client_sec_permissions("TESTCLIEN", sber())
        .expect("permissions");
    assert_eq!(perm.client, "TESTCLIEN");
    assert_eq!(perm.union, "");
    assert_eq!((perm.sec_id, perm.market), (26, 1));
    assert_eq!(perm.sec_code, "SBER");
    assert_eq!(perm.board, "TQBR");
    assert!(!perm.tradeable && perm.marketable && !perm.longable && !perm.shortable);
    assert_eq!(perm.reg_rate_long, Decimal::new(0, 2));
    assert_eq!(perm.reg_rate_short, Decimal::new(0, 2));
    assert!(perm.risk_rate_long.is_none() && perm.risk_rate_short.is_none());
    assert!(perm.reserate_long.is_none() && perm.reserate_short.is_none());
}

/// Each 0x0e R_SEC_MKT_PERMIT record produces a `MarketOrd` (no dedup).
#[tokio::test]
async fn market_ord_event() {
    let srv = server(margin_snapshot(), |_| {});
    let c = dial(&srv).await;
    srv.queue_main(fixture("records/testdata/marketord-inject.hex"));
    let (events, _) = c.poll().await.expect("poll");
    assert_eq!(
        market_ords(&events),
        [(26, true, "SBER"), (26, false, "SBER")]
    );
}

fn market_ords(events: &[Event]) -> Vec<(u16, bool, &str)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::MarketOrd(MarketOrd {
                sec_id,
                permit,
                sec_code,
                ..
            }) => Some((*sec_id, *permit, sec_code.as_str())),
            _ => None,
        })
        .collect()
}

/// The DLL validation texts of the commands (the Client-level part of `TestMarginErrors`).
#[tokio::test]
async fn margin_errors() {
    let srv = server(margin_snapshot(), |_| {});
    let c = dial(&srv).await;
    let unknown = Symbol::new("TQBR", "NOPE");
    let missing = "Инструмент не найден ('seccode'=NOPE, 'board='TQBR)";
    let invalid = |e: Error| {
        assert!(matches!(e, Error::InvalidArgument(_)), "{e:?}");
        e.to_string()
    };
    assert_eq!(
        invalid(c.max_buy_sell_tplus("", &[sber()]).unwrap_err()),
        "Client not specified."
    );
    assert_eq!(
        invalid(c.max_buy_sell_tplus("NOPE", &[sber()]).unwrap_err()),
        "Wrong client specifited."
    );
    assert_eq!(
        invalid(
            c.max_buy_sell_tplus("TESTCLIEN", std::slice::from_ref(&unknown))
                .unwrap_err()
        ),
        missing
    );
    assert_eq!(
        invalid(c.max_buy_sell("", "", &[sber()]).unwrap_err()),
        "Parameters \"union\" and \"client\" should not be empty"
    );
    assert_eq!(
        invalid(c.max_buy_sell("NOPE", "", &[sber()]).unwrap_err()),
        "{8} Неверное значение параметра 'szClient'."
    );
    assert_eq!(
        invalid(c.max_buy_sell("", "NOPE", &[sber()]).unwrap_err()),
        "{8} Неверное значение параметра 'szUnion'."
    );
    assert_eq!(
        invalid(c.client_sec_permissions("NOPE", sber()).unwrap_err()),
        "Неизвестный код клиента"
    );
    assert_eq!(
        invalid(c.client_sec_permissions("TESTCLIEN", unknown).unwrap_err()),
        missing
    );
    assert_eq!(
        invalid(c.client_sec_permissions_union("NOPE", sber()).unwrap_err()),
        "Неизвестный код юниона"
    );
}

/// tplus rejects an MCT client, max_buy_sell answers success with zeros, permissions works for
/// it (margin.md, O).
#[tokio::test]
async fn margin_mct_behavior() {
    let srv = server(mct_snapshot(), |_| {});
    let c = dial(&srv).await;
    let err = c.max_buy_sell_tplus("TESTCLIEN", &[sber()]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Данная команда не может быть выполнена для MCT клиента"
    );
    let rows = c
        .max_buy_sell("TESTCLIEN", "", &[sber()])
        .expect("MCT max_buy_sell");
    assert_eq!(rows, [row(0, 0)]);
    let perm = c
        .client_sec_permissions("TESTCLIEN", sber())
        .expect("MCT permissions");
    assert_eq!(perm.sec_id, 26);
}

/// A secid that is not in the catalog still yields an event with the 12-question-mark seccode
/// placeholder (margin.md, D).
#[tokio::test]
async fn market_ord_unknown_sec_id() {
    let srv = server(margin_snapshot(), |_| {});
    let c = dial(&srv).await;
    srv.queue_main(vec![0x0e, 0x27, 0x0f, 0x01]); // secid 9999, permit yes
    let (events, _) = c.poll().await.expect("poll");
    assert_eq!(market_ords(&events), [(9999, true, "????????????")]);
}

/// Every 0x0e record is reported, without dedup (O).
#[tokio::test]
async fn market_ord_every_record() {
    let srv = server(margin_snapshot(), |_| {});
    let c = dial(&srv).await;
    srv.queue_main(vec![
        0x0e, 0x00, 0x1a, 0x01, 0x0e, 0x00, 0x1a, 0x00, 0x0e, 0x00, 0x1a, 0x01,
    ]);
    let (events, _) = c.poll().await.expect("poll");
    assert_eq!(
        market_ords(&events),
        [(26, true, "SBER"), (26, false, "SBER"), (26, true, "SBER")]
    );
}

/// A 0x0e record inside the load snapshot is reported from the end-of-load stream too.
#[tokio::test]
async fn market_ord_during_load() {
    let snapshot = [
        margin_snapshot(),
        fixture("records/testdata/marketord-inject.hex"),
    ]
    .concat();
    let srv = server(snapshot, |_| {});
    let (_c, events) = dial_capture(&srv).await;
    assert_eq!(
        market_ords(&events),
        [(26, true, "SBER"), (26, false, "SBER")]
    );
}

/// Without a 0x0a record the maxbuy/maxsell formula returns the explicit I failure, not
/// success 0/0.
#[tokio::test]
async fn margin_rate_unknown_fails() {
    let mut store = margin_snapshot();
    // The R_SEC_RATE record is the last one of the fixture: 0a, W secid 26, L 29146.
    let rate = [0x0a, 0x00, 0x1a, 0xa2, 0x1d, 0x07];
    assert!(store.ends_with(&rate), "the fixture ends with R_SEC_RATE");
    store.truncate(store.len() - rate.len());
    let srv = server(store, |_| {});
    let c = dial(&srv).await;
    let err = c.max_buy_sell("TESTCLIEN", "", &[sber()]).unwrap_err();
    assert_eq!(err.to_string(), "rate is not known for secid 26 (I)");
    let err = c.max_buy_sell_tplus("TESTCLIEN", &[sber()]).unwrap_err();
    assert_eq!(err.to_string(), "rate is not known for secid 26 (I)");
}

/// A real reconnect installs a new session and must not keep the R_SEC_RATE prices of the
/// previous one.
#[tokio::test]
async fn relogin_resets_margin_rates() {
    let first = server(margin_snapshot(), |_| {});
    let second = server(client_snapshot(), |_| {});
    let dial_fn = first_then_second(&first, &second);
    let c = Client::dial(config(dial_fn)).await.expect("dial");
    assert_eq!(
        c.max_buy_sell("TESTCLIEN", "", &[sber()])
            .expect("known rate"),
        [row(13210, 15210)]
    );
    c.reconnect().await.expect("reconnect");
    let err = c.max_buy_sell("TESTCLIEN", "", &[sber()]).unwrap_err();
    assert_eq!(err.to_string(), "rate is not known for secid 26 (I)");
}

/// With a union category the client fetches the RQ_INQUIRE_UT template after the load and
/// answers in the DLL risk form (S, production 2026-11-05: SBER riskrate 15.00, all rights
/// true, reserate 0.00, no union attribute for a client request).
#[tokio::test]
async fn cln_sec_permissions_from_margin_template() {
    use std::io::Write;

    let mut union = vec![0x68];
    union.extend(pack_uint(42));
    union.extend(b"TESTUNION\0");
    union.extend(b"TESTCAT\0");
    union.push(0x12);
    let snapshot = [margin_snapshot(), union].concat();
    let xml = br#"<template id="18" name="TEST" short="100" long="100" shortable="0" longable="1" marketable="0" tradeable="1"><instruments><instr seccode="SBER" W="100" mkt="1" tradeable="1" longable="1" shortable="1" marketable="1" long="15.00" short="15.00" BA="SBER"/></instruments></template>"#;
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(xml).unwrap();
    let doc = enc.finish().unwrap();
    let mut reply = vec![0x0f];
    reply.extend(pack_uint(xml.len() as u64));
    reply.extend(pack_uint(doc.len() as u64));
    reply.extend(pack_uint(doc.len() as u64));
    reply.extend(&doc);
    let srv = server(snapshot, |_| {});
    srv.handle(RQ_INQUIRE_UT, move |_| (REPLY_FLAGS, reply.clone()));
    let c = dial(&srv).await;
    assert_eq!(payloads(&srv, RQ_INQUIRE_UT), ["1200"]);
    let perm = c
        .client_sec_permissions("TESTCLIEN", sber())
        .expect("permissions");
    assert_eq!(perm.client, "TESTCLIEN");
    assert_eq!(perm.union, "");
    assert_eq!((perm.sec_id, perm.market), (26, 1));
    assert!(perm.tradeable && perm.marketable && perm.longable && perm.shortable);
    let d = |u| Some(Decimal::new(u, 2));
    assert_eq!(perm.risk_rate_long, d(1500));
    assert_eq!(perm.risk_rate_short, d(1500));
    // The template has no Rlong/Rshort: zero units.
    assert_eq!(perm.reserate_long.map(|r| r.units), Some(0));
    assert_eq!(perm.reserate_short.map(|r| r.units), Some(0));
}

// ---------------------------------------------------------------------------------------------
// News.

fn news_fixture() -> Vec<u8> {
    fixture("records/testdata/news-inject.hex")
}

/// The 0x36 upload record of news-inject.hex (the 0x35 header record precedes it; neither has a
/// size prefix).
fn upload_only() -> Vec<u8> {
    let raw = news_fixture();
    let at = raw
        .windows(4)
        .position(|w| w == [0x36, 0x03, 0x21, 0x7d])
        .expect("0x36 record");
    raw[at..].to_vec()
}

/// A 0x36 header-only record (flags=1) in the O variable-C-string layout.
fn upload_header_record(id: u64) -> Vec<u8> {
    let mut out = vec![0x36, 1];
    out.extend(pack_uint(id));
    out.extend(pack_uint(1_762_300_000));
    out.extend(b"TESTNEWSSOURCE\0");
    out.extend(b"Header only\0");
    out.push(0);
    out
}

fn news_server(snapshot: Vec<u8>) -> (Arc<Server>, Arc<Mutex<Vec<u8>>>) {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&captured);
    let srv = server(snapshot, |_| {});
    srv.handle(RQ_GET_NEWS, move |payload| {
        *sink.lock().unwrap() = payload.to_vec();
        (REPLY_FLAGS, Vec::new())
    });
    (srv, captured)
}

/// Both RQ_GETNEWS payloads of news.md: the mixed store (0x35 1001 + 0x36 2002) sends
/// 999,1001,2,1 and the 0x36-only store (2002) sends 2000,2002,2,1; the anchor is the minimum
/// stored id.
#[tokio::test]
async fn old_news_payload_matches_dll() {
    let cases = [
        (
            "mixed",
            [client_snapshot(), news_fixture()].concat(),
            "713e913e0201",
        ),
        (
            "upload only",
            [client_snapshot(), upload_only()].concat(),
            "017d217d0201",
        ),
        (
            "min id",
            [
                client_snapshot(),
                upload_header_record(1001),
                upload_header_record(1500),
            ]
            .concat(),
            "713e913e0201",
        ),
    ];
    for (name, store, want) in cases {
        let (srv, captured) = news_server(store);
        let c = dial(&srv).await;
        c.old_news(2).await.expect(name);
        assert_eq!(hex_of(&captured.lock().unwrap()), want, "{name}");
    }
}

/// The DLL validation texts of both commands (the Client-level part of `TestNewsErrors`).
#[tokio::test]
async fn news_errors() {
    let (srv, _) = news_server([client_snapshot(), news_fixture()].concat());
    let c = dial(&srv).await;
    for (count, text) in [
        (
            0,
            "News count must be in interval from 1 to 100. Received value is 0",
        ),
        (
            101,
            "News count must be in interval from 1 to 100. Received value is 101",
        ),
        (
            -1,
            "News count must be in interval from 1 to 100. Received value is -1",
        ),
    ] {
        let err = c.old_news(count).await.unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
        assert_eq!(err.to_string(), text);
    }
    let err = c.news_body(999_999).await.unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    assert_eq!(err.to_string(), "Header with id = 999999 not found");
    assert_eq!(count_requests(&srv, RQ_GET_NEWS), 0);
    // A refused request is wrapped like Go's "RQ_GETNEWS: %w".
    srv.reject(RQ_GET_NEWS);
    let err = c.old_news(2).await.unwrap_err();
    assert!(err.to_string().starts_with("RQ_GETNEWS: "), "{err}");
}

/// get_news_body sends the D+O payload (2002,2002,1,2) and reports the id.
#[tokio::test]
async fn get_news_body_request() {
    let (srv, captured) = news_server([client_snapshot(), news_fixture()].concat());
    let c = dial(&srv).await;
    let body = c.news_body(2002).await.expect("news_body");
    assert_eq!(body.id, 2002);
    assert!(body.text.is_empty(), "the body arrives asynchronously");
    assert_eq!(hex_of(&captured.lock().unwrap()), "217d217d0102");
}

/// An empty news store sends 0..0x7fffffff (news.md D; the mixed-store rule is I).
#[tokio::test]
async fn old_news_empty_store_payload() {
    let (srv, captured) = news_server(client_snapshot());
    let c = dial(&srv).await;
    c.old_news(2).await.expect("old_news");
    assert_eq!(hex_of(&captured.lock().unwrap()), "00f4ffffff070201");
}

/// get_news_body sends RQ_GETNEWS (reply empty) and the body arrives as S RQ_MAIN 0x36 flags=2
/// for the requested header; a following 0x18 record is not lost.
#[tokio::test]
async fn news_body_callback_s() {
    let header = fixture("records/testdata/news-header-live-inject.hex");
    let mut body = fixture("records/testdata/news-body-live-inject.hex");
    body.extend([0x18, 0x01]);
    let (srv, _) = news_server([client_snapshot(), header].concat());
    let c = dial(&srv).await;
    c.news_body(15_979_127).await.expect("news_body");
    srv.queue_main(body);
    let (events, _) = c.poll().await.expect("poll");
    let bodies: Vec<&NewsBody> = events
        .iter()
        .filter_map(|e| match e {
            Event::NewsBody(b) => Some(b),
            _ => None,
        })
        .collect();
    assert_eq!(bodies.len(), 1, "{events:?}");
    assert_eq!(bodies[0].id, 15_979_131);
    assert!(
        bodies[0]
            .text
            .starts_with("В среду цены на нефть резко упали"),
        "{}",
        bodies[0].text
    );
    // The request is consumed: the same body is not emitted twice.
    srv.queue_main(fixture("records/testdata/news-body-live-inject.hex"));
    let (events, _) = c.poll().await.expect("poll");
    assert!(events.iter().all(|e| !matches!(e, Event::NewsBody(_))));
    // The stream is still healthy.
    c.poll().await.expect("poll after the body");
}

// ---------------------------------------------------------------------------------------------
// Options.

/// RQ_FAMILY_STRIKES and RQ_CERTAIN_OPTIONS refuse below the protocol gate with the DLL text;
/// RQ_OPTION_FAMILIES has no gate.
#[tokio::test]
async fn options_version_gate() {
    let srv = server(client_snapshot(), |s| s.protocol = 0);
    srv.handle(RQ_OPTION_FAMILIES, |_| (REPLY_FLAGS, vec![0]));
    let c = dial(&srv).await;
    let mut req = OptionsRequest::default();
    req.opt_codes = vec!["SBER_OPT".into()];
    let err = c.options(req).await.unwrap_err();
    assert!(err.is_unsupported_request(), "{err:?}");
    assert_eq!(err.to_string(), "Unsupported request.");
    let err = c
        .family_strikes(sber(), Timestamp::from_civil(2026, 12, 17, 0, 0, 0, 0))
        .await
        .unwrap_err();
    assert!(err.is_unsupported_request(), "{err:?}");
    assert_eq!(count_requests(&srv, RQ_FAMILY_STRIKES), 0);
    assert_eq!(count_requests(&srv, RQ_CERTAIN_OPTIONS), 0);
    // No gate: the request is sent and the stored families (none yet) returned.
    let families = c.option_families(sber()).await.expect("option_families");
    assert!(families.is_empty());
    assert_eq!(payloads(&srv, RQ_OPTION_FAMILIES), ["001a"]);
    // Other Unsupported errors are not the DLL gate.
    assert!(!Error::Unsupported("other".into()).is_unsupported_request());
}

/// Above the gate the requests are sent with the O/D payloads.
#[tokio::test]
async fn option_requests_payloads() {
    let srv = server(client_snapshot(), |s| s.protocol = 0x45);
    srv.handle(RQ_FAMILY_STRIKES, |_| (REPLY_FLAGS, vec![0]));
    srv.handle(RQ_CERTAIN_OPTIONS, |_| (REPLY_FLAGS, Vec::new()));
    let c = dial(&srv).await;
    // The family id is the expiration date in days since the epoch (17.12.2026 is 20804).
    c.family_strikes(sber(), Timestamp::from_civil(2026, 12, 17, 0, 0, 0, 0))
        .await
        .expect("family_strikes");
    assert_eq!(payloads(&srv, RQ_FAMILY_STRIKES), ["001a421405"]);
    let mut req = OptionsRequest::default();
    req.opt_codes = vec!["A".into(), "B".into()];
    let options = c.options(req).await.expect("options");
    assert!(options.is_empty());
    // One Z25 C-string per option code.
    assert_eq!(payloads(&srv, RQ_CERTAIN_OPTIONS), [hex_of(b"A\0B\0")]);
    let err = c.options(OptionsRequest::default()).await.unwrap_err();
    assert_eq!(err.to_string(), "No seccodes found");
    let err = c
        .option_families(Symbol::new("TQBR", "NOPE"))
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Инструмент не найден ('seccode'=NOPE, 'board'=TQBR)"
    );
}
