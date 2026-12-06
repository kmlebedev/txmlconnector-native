//! Tests of the trading commands of `Client`: orders, stop and conditional orders, RPS/REPO and
//! the password change (ports of `client_orders_test.go`, `client_moveorder_test.go`,
//! `client_stoporders_test.go`, `client_rps_test.go` and `client_password_test.go`).
//!
//! Everything runs against the in-process test server: no network, no real order.

mod common;

use std::sync::Arc;
use std::time::Duration;

use std::future::IntoFuture;
use txmlconnector_native::model::{
    Decimal, Event, MoveOrder, NewCondOrder, NewOrder, NewRepoOrder, NewRpsOrder, NewStopOrder,
    StopLoss, Symbol, TakeProfit, Timestamp, TransactionId,
};
use txmlconnector_native::testserver::{REPLY_FLAGS, Server};
use txmlconnector_native::{Client, ClientConfig, Error, RunOptions};

use common::{
    TEST_LOGIN, TEST_PASSWORD, client_snapshot, count_requests, fixture, new_startup_server,
    pack_uint, sized_record, tail_client,
};

const RQ_CHANGE_PWD: u8 = 3;
const RQ_TIME: u8 = 50;
const RQ_TRANSACT: u8 = 14;
const RQ_RELOGIN: u8 = 63;
const RQ_RECOVER: u8 = 64;
const RQ_MAKE_COND_OWN: u8 = 112;
/// The O success reply of RQ_TRANSACT: code 0, then the packed transaction id 1.
const TRANSACT_OK: [u8; 4] = [0x00, 0x10, 0x00, 0x10];

/// A server with the SBER security and the live client record in its load snapshot, so the
/// order commands can resolve the numeric client id (Go `clientSnapshot`).
fn order_server() -> Server {
    let mut srv = new_startup_server();
    srv.snapshot = client_snapshot();
    srv
}

/// A server whose RQ_TRANSACT answers `reply`.
fn transact_server(reply: &'static [u8]) -> Arc<Server> {
    let srv = order_server();
    srv.handle(RQ_TRANSACT, move |_| (REPLY_FLAGS, reply.to_vec()));
    Arc::new(srv)
}

async fn dial(srv: &Arc<Server>) -> Client {
    let mut cfg = ClientConfig::default();
    cfg.address = "testserver:0".into();
    cfg.login = TEST_LOGIN.into();
    cfg.password = TEST_PASSWORD.into();
    cfg.dial = Some(srv.dialer());
    Client::dial(cfg).await.expect("dial")
}

fn sber() -> Symbol {
    Symbol::new("TQBR", "SBER")
}

fn dec(units: i64, scale: u8) -> Decimal {
    Decimal::new(units, scale)
}

fn transacts(srv: &Server) -> Vec<Vec<u8>> {
    srv.requests()
        .into_iter()
        .filter(|r| r.typ == RQ_TRANSACT)
        .map(|r| r.payload)
        .collect()
}

/// The single RQ_TRANSACT payload the server saw.
fn one_transact(srv: &Server) -> Vec<u8> {
    let mut all = transacts(srv);
    assert_eq!(all.len(), 1, "RQ_TRANSACT payloads = {all:x?}");
    all.remove(0)
}

fn buy_order() -> NewOrder {
    let mut o = NewOrder::default();
    o.client = "TESTCLIEN".into();
    o.symbol = sber();
    o.buy_sell = b'B';
    o.price = dec(10000, 2);
    o.quantity = 1;
    o.unfilled = "PutInQueue".into();
    o
}

/// A fixture payload of `native/records/testdata` with the anonymized packed client id (three
/// bytes at `offset`) replaced by the id of the session's client.
fn with_client(name: &str, offset: usize) -> Vec<u8> {
    let raw = fixture(&format!("records/testdata/{name}"));
    let mut out = raw[..offset].to_vec();
    out.extend(pack_uint(tail_client().0));
    out.extend_from_slice(&raw[offset + 3..]);
    out
}

fn expect_invalid(err: Error, text: &str) {
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    assert_eq!(err.to_string(), text);
}

fn expect_unsupported(err: Error, contains: &[&str]) {
    assert!(matches!(err, Error::Unsupported(_)), "{err:?}");
    for part in contains {
        assert!(err.to_string().contains(part), "{err} lacks {part:?}");
    }
}

/// The O neworder payload: B01, B00, W secid, W board, G client_id, B buysell, B00, L price, L
/// quantity, 9 zero bytes; checked literally and against the fixture of the DLL.
#[tokio::test]
async fn new_order_payload_matches_dll() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    let pending = c.new_order(buy_order());
    let local_id = pending.local_id();
    let id = pending.await.expect("new_order");
    assert_eq!(id, TransactionId(1));
    assert!(c.take_transaction_outcome(local_id).is_none());
    let got = one_transact(&srv);

    let mut want = vec![1, 0, 0, 26, 0, 37];
    want.extend(pack_uint(tail_client().0));
    want.extend([b'B', 0]);
    want.extend(pack_uint(10000));
    want.extend(pack_uint(1));
    want.extend([0; 9]);
    assert_eq!(got, want);
    assert_eq!(got, with_client("transact-neworder-payload.hex", 6));
    assert!(srv.errors().is_empty(), "{:?}", srv.errors());
}

/// The O cancelorder payload `02 01 10 00`.
#[tokio::test]
async fn cancel_order_payload_matches_dll() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    c.cancel_order(TransactionId(1)).await.expect("cancel");
    assert_eq!(one_transact(&srv), [0x02, 0x01, 0x10, 0x00]);
    assert_eq!(
        one_transact(&srv),
        fixture("records/testdata/transact-cancelorder-payload.hex")
    );
}

/// P1 regression: a price of scale 0 (`100`) must reach the payload as 10000 for the TQBR
/// decimals.
#[tokio::test]
async fn new_order_price_scale() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    let mut o = buy_order();
    o.price = dec(100, 0);
    c.new_order(o).await.expect("new_order");
    let got = one_transact(&srv);
    // 1, 0, secid (2), board (2), client id (packed), side, 0, then the price.
    let client = pack_uint(tail_client().0);
    let at = 6 + client.len() + 2;
    assert_eq!(&got[at..at + 3], pack_uint(10000).as_slice(), "{got:x?}");
}

/// An order of another numeric client is dropped; the own order after it is delivered.
#[tokio::test]
async fn order_foreign_client_filtered() {
    let srv = Arc::new(order_server());
    let c = dial(&srv).await;
    let client_id = tail_client().0;
    srv.queue_main(order_with_client(client_id + 12345));
    srv.queue_main(order_with_client(client_id));
    let (events, _) = c.poll().await.expect("poll");
    let orders: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Order(o) => Some(o),
            _ => None,
        })
        .collect();
    assert_eq!(orders.len(), 1, "{events:?}");
    assert_eq!(orders[0].transaction_id, TransactionId(1));
    assert_eq!(orders[0].client, "TESTCLIEN");
    assert_eq!(c.orders().len(), 1);
    assert_eq!(c.orders()[0].transaction_id, TransactionId(1));
}

/// The R_ORD_NEW fixture with its numeric client id replaced (body: L order_id, W secid, W
/// board, G client_id, ...).
fn order_with_client(client_id: u64) -> Vec<u8> {
    let rec = fixture("records/testdata/order-new-inject.hex");
    assert_eq!(rec[0], 0x03);
    let body = &rec[3..];
    let n = usize::from(body[5] & 7) + 1;
    let mut patched = body[..5].to_vec();
    patched.extend(pack_uint(client_id));
    patched.extend_from_slice(&body[5 + n..]);
    sized_record(0x03, &patched)
}

/// A known rejection keeps the DLL message; an empty reply is an unknown outcome that carries
/// the local number. Neither is retried.
#[tokio::test]
async fn transaction_error_messages() {
    let srv = transact_server(&[1]);
    let c = dial(&srv).await;
    let err = c.new_order(buy_order()).await.unwrap_err();
    assert!(matches!(err, Error::Transaction { code: 1, .. }), "{err:?}");
    assert_eq!(
        err.to_string(),
        "transaq: transaction rejected (RSM code 1): Клиент не допущен к торгам."
    );
    assert_eq!(transacts(&srv).len(), 1);

    let srv = transact_server(&[]);
    let c = dial(&srv).await;
    let err = c.new_order(buy_order()).await.unwrap_err();
    let Error::OutcomeUnknown { local_id, .. } = &err else {
        panic!("{err:?}");
    };
    assert!(local_id.0 > 0);
    assert!(
        err.to_string().starts_with(&format!(
            "transaq: transaction {} outcome is unknown: ",
            local_id.0
        )),
        "{err}"
    );
    assert_eq!(transacts(&srv).len(), 1);
}

#[tokio::test]
async fn dropped_order_before_write_stores_nothing() {
    let srv = transact_server(&TRANSACT_OK);
    srv.set_reply_delay(RQ_TIME, Duration::from_millis(100));
    let c = dial(&srv).await;
    let c1 = c.clone();
    let blocker = tokio::spawn(async move { c1.server_time_difference().await });
    while count_requests(&srv, RQ_TIME) == 0 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let pending = c.new_order(buy_order());
    let local_id = pending.local_id();
    let task = tokio::spawn(pending.into_future());
    tokio::time::sleep(Duration::from_millis(20)).await;
    task.abort();
    let _ = task.await;
    blocker.await.unwrap().expect("time reply");
    tokio::time::sleep(Duration::from_millis(20)).await;

    assert_eq!(count_requests(&srv, RQ_TRANSACT), 0);
    assert!(c.take_transaction_outcome(local_id).is_none());
}

#[tokio::test]
async fn dropped_order_keeps_success_outcome() {
    let srv = transact_server(&TRANSACT_OK);
    srv.set_reply_delay(RQ_TRANSACT, Duration::from_millis(100));
    let c = dial(&srv).await;
    let pending = c.new_order(buy_order());
    let local_id = pending.local_id();
    let task = tokio::spawn(pending.into_future());
    while count_requests(&srv, RQ_TRANSACT) == 0 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    task.abort();
    let _ = task.await;

    let outcome = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(outcome) = c.take_transaction_outcome(local_id) {
                break outcome;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("saved outcome");
    assert!(matches!(outcome, Ok(TransactionId(1))), "{outcome:?}");
    assert!(c.take_transaction_outcome(local_id).is_none());
    assert_eq!(count_requests(&srv, RQ_TRANSACT), 1);
}

#[tokio::test]
async fn dropped_order_keeps_unknown_outcome() {
    let srv = transact_server(&TRANSACT_OK);
    srv.set_reply_delay(RQ_TRANSACT, Duration::from_secs(5));
    let c = dial(&srv).await;
    let pending = c.new_order(buy_order());
    let local_id = pending.local_id();
    let task = tokio::spawn(pending.into_future());
    while count_requests(&srv, RQ_TRANSACT) == 0 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    task.abort();
    let _ = task.await;
    srv.drop_connections();

    let outcome = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(outcome) = c.take_transaction_outcome(local_id) {
                break outcome;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("saved outcome");
    let Err(Error::OutcomeUnknown { local_id: got, .. }) = outcome else {
        panic!("unexpected outcome: {outcome:?}");
    };
    assert_eq!(got, local_id);
    assert_eq!(count_requests(&srv, RQ_TRANSACT), 1);
}

/// Flags without an oracle payload mapping are rejected explicitly instead of silently
/// becoming PutInQueue bytes; nothing is sent.
#[tokio::test]
async fn new_order_rejects_unsupported_flags() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    let mut o = buy_order();
    o.unfilled = "FOK".into();
    expect_unsupported(
        c.new_order(o).await.unwrap_err(),
        &["not supported", "\"FOK\""],
    );
    for flag in 0..3 {
        let mut o = buy_order();
        match flag {
            0 => o.by_market = true,
            1 => o.use_credit = true,
            _ => o.no_split = true,
        }
        expect_unsupported(c.new_order(o).await.unwrap_err(), &["not encoded"]);
    }
    let mut o = buy_order();
    o.broker_ref = "ref".into();
    expect_unsupported(c.new_order(o).await.unwrap_err(), &["not encoded"]);
    let mut o = buy_order();
    o.buy_sell = b'X';
    expect_invalid(
        c.new_order(o).await.unwrap_err(),
        "transaq: neworder buysell must be B or S",
    );
    assert!(transacts(&srv).is_empty());
}

/// The expdate payload field is not recovered (I): rejected explicitly.
#[tokio::test]
async fn new_order_exp_date_rejected() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    let mut o = buy_order();
    o.exp_date = Some(Timestamp::from_unix_nanos(1_793_000_000_000_000_000));
    expect_unsupported(
        c.new_order(o).await.unwrap_err(),
        &["expdate", "not encoded"],
    );
    assert!(transacts(&srv).is_empty());
}

/// The hidden payload field is not recovered (I): rejected explicitly.
#[tokio::test]
async fn new_order_hidden_rejected() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    let mut o = buy_order();
    o.hidden = 1;
    expect_unsupported(
        c.new_order(o).await.unwrap_err(),
        &["hidden", "not encoded"],
    );
    assert!(transacts(&srv).is_empty());
}

/// Unknown security and unknown client fail before anything is sent.
#[tokio::test]
async fn new_order_unknown_identity() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    let mut o = buy_order();
    o.symbol = Symbol::new("TQBR", "NOPE");
    expect_invalid(
        c.new_order(o).await.unwrap_err(),
        "transaq: unknown security TQBR:NOPE",
    );
    let mut o = buy_order();
    o.client = "NOPE".into();
    expect_invalid(
        c.new_order(o).await.unwrap_err(),
        "transaq: unknown client \"NOPE\"",
    );
    assert!(transacts(&srv).is_empty());
}

/// The S payload is `02 01 <packed L txid> 00` (fixture `transact-moveorder-live.hex`).
#[tokio::test]
async fn move_order_payload_matches_s() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    let mut m = MoveOrder::default();
    m.transaction_id = TransactionId(20);
    m.price = dec(100, 2);
    c.move_order(m).await.expect("move_order");
    let got = one_transact(&srv);
    assert_eq!(got, [0x02, 0x01, 0x41, 0x01, 0x00]);
    assert_eq!(got, fixture("records/testdata/transact-moveorder-live.hex"));

    let mut m = MoveOrder::default();
    expect_invalid(
        c.move_order(m.clone()).await.unwrap_err(),
        "Wrong transactionid value.",
    );
    m.transaction_id = TransactionId(1);
    m.move_flag = 4;
    expect_invalid(
        c.move_order(m.clone()).await.unwrap_err(),
        "Wrong moveflag value.",
    );
    m.move_flag = 2;
    expect_invalid(c.move_order(m).await.unwrap_err(), "Cannot find quantity.");
    assert_eq!(
        transacts(&srv).len(),
        1,
        "the invalid requests send nothing"
    );
}

/// makeordown: RQ_MAKE_COND_OWN (112) with the packed id, only for a known watching conditional
/// order; refusal and server text as in Go.
#[tokio::test]
async fn make_ord_own_needs_a_watching_conditional_order() {
    let srv = order_server();
    let seen = Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
    let reply = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    {
        let (seen, reply) = (Arc::clone(&seen), Arc::clone(&reply));
        srv.handle(RQ_MAKE_COND_OWN, move |p| {
            seen.lock().unwrap().push(p.to_vec());
            (REPLY_FLAGS, reply.lock().unwrap().clone())
        });
    }
    let srv = Arc::new(srv);
    let c = dial(&srv).await;
    let refused = "Cannot make specified transaction_id an own conditional order";
    for id in [1, 0] {
        let err = c.make_ord_own(TransactionId(id)).await.unwrap_err();
        assert!(matches!(err, Error::NotOwnCondOrder), "{err:?}");
        assert_eq!(err.to_string(), refused);
    }
    assert!(
        seen.lock().unwrap().is_empty(),
        "nothing is sent for an unknown order"
    );

    srv.queue_main(order_with_client(tail_client().0));
    let (events, _) = c.poll().await.expect("poll");
    assert!(
        events.iter().any(|e| matches!(e, Event::Order(_))),
        "{events:?}"
    );
    c.make_ord_own(TransactionId(1))
        .await
        .expect("make_ord_own");
    assert_eq!(*seen.lock().unwrap(), [vec![0x10]]);

    *reply.lock().unwrap() = b"\xcd\xe5\xf2\0".to_vec(); // CP1251 text
    let err = c.make_ord_own(TransactionId(1)).await.unwrap_err();
    assert!(
        matches!(&err, Error::ServerText(t) if t == "Нет"),
        "{err:?}"
    );
}

/// The O 2-byte payload `17 10`.
#[tokio::test]
async fn cancel_stop_order_payload_matches_dll() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    c.cancel_stop_order(TransactionId(1))
        .await
        .expect("cancel_stop_order");
    let got = one_transact(&srv);
    assert_eq!(got, [0x17, 0x10]);
    assert_eq!(
        got,
        fixture("records/testdata/transact-cancelstoporder-payload.hex")
    );
}

fn stop_order(sl: bool, tp: bool) -> NewStopOrder {
    let mut o = NewStopOrder::default();
    o.client = "TESTCLIEN".into();
    o.symbol = sber();
    o.buy_sell = b'B';
    if sl {
        let mut s = StopLoss::default();
        s.activation_price = dec(10000, 2);
        s.order_price = dec(9000, 2);
        s.quantity = 1;
        o.stop_loss = Some(s);
    }
    if tp {
        let mut t = TakeProfit::default();
        t.activation_price = dec(30000, 2);
        t.quantity = 1;
        o.take_profit = Some(t);
    }
    o
}

/// The builder reproduces the O payload (activation 100, order 90, quantity 1, take profit 300)
/// modulo the anonymized client id, which comes from the catalog.
#[tokio::test]
async fn new_stop_order_payload_matches_dll() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    c.new_stop_order(stop_order(true, true))
        .await
        .expect("new_stop_order");
    assert_eq!(
        one_transact(&srv),
        with_client("transact-newstoporder-payload.hex", 7)
    );
}

/// The conditional order uses the base 0x01 type with the cond fields (price 100, quantity 1,
/// cond 290, two times).
#[tokio::test]
async fn new_cond_order_payload_matches_dll() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    c.new_cond_order(cond_order("Bid"))
        .await
        .expect("new_cond_order");
    assert_eq!(
        one_transact(&srv),
        with_client("transact-newcondorder-payload.hex", 6)
    );
}

fn cond_order(cond_type: &str) -> NewCondOrder {
    // 2026-11-05 10:00:00 and 18:00:00 UTC.
    let at = |h: i64| Timestamp::from_unix_nanos((1_793_872_800 + (h - 10) * 3600) * 1_000_000_000);
    let mut o = NewCondOrder::default();
    o.client = "TESTCLIEN".into();
    o.symbol = sber();
    o.buy_sell = b'B';
    o.price = dec(10000, 2);
    o.quantity = 1;
    o.cond_type = cond_type.into();
    o.cond_value = dec(29000, 2);
    o.valid_after = Some(at(10));
    o.valid_before = Some(at(18));
    o
}

/// The RE-3 leg formulas: SL-only 27 B with flags 00 01, TP-only 26 B with flags 03 10, both
/// 35 B with flags 03 11.
#[tokio::test]
async fn stop_order_leg_payloads() {
    let expected = |flag_a: u8, flag_b: u8, legs: &str| {
        let mut w = vec![0x14, 0, 0, 0, 26, 0, 37];
        w.extend(pack_uint(tail_client().0));
        w.extend([b'B', flag_a, flag_b, 0, 0, 0, 0]);
        w.extend(hex::decode(legs).unwrap());
        w
    };
    for (sl, tp, want) in [
        (true, false, expected(0x00, 0x01, "02710282320210000000")),
        (false, true, expected(0x03, 0x10, "025307000010000000")),
        (
            true,
            true,
            expected(0x03, 0x11, "027102823202100000025307000010000000"),
        ),
    ] {
        let srv = transact_server(&TRANSACT_OK);
        let c = dial(&srv).await;
        c.new_stop_order(stop_order(sl, tp))
            .await
            .expect("new_stop_order");
        let got = one_transact(&srv);
        assert_eq!(got, want, "sl={sl} tp={tp}");
        assert_eq!(
            got.len(),
            if sl && tp {
                35
            } else if sl {
                27
            } else {
                26
            }
        );
    }

    // Validation: nothing is sent.
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    let mut o = stop_order(false, false);
    expect_invalid(
        c.new_stop_order(o.clone()).await.unwrap_err(),
        "Cannot find stop-loss activation price.",
    );
    o = stop_order(true, false);
    o.buy_sell = b'X';
    expect_invalid(
        c.new_stop_order(o).await.unwrap_err(),
        "Buisell can be only 'B' or 'S'.",
    );
    let mut o = stop_order(true, false);
    o.stop_loss.as_mut().unwrap().quantity = 0;
    expect_invalid(
        c.new_stop_order(o).await.unwrap_err(),
        "Cannot find stop-loss quantity.",
    );
    let mut o = stop_order(true, false);
    o.linked_order_no = 5;
    expect_unsupported(
        c.new_stop_order(o).await.unwrap_err(),
        &["linkedorderno/brokerref"],
    );
    assert!(transacts(&srv).is_empty());
}

/// The cond_type payload byte (O: Bid=01, BidOrLast=02, AskOrLast=04; Last and Time are
/// rejected) and the required fields.
#[tokio::test]
async fn new_cond_order_condition_types() {
    for (cond, want_byte) in [("Bid", 0x01), ("BidOrLast", 0x02), ("AskOrLast", 0x04)] {
        let srv = transact_server(&TRANSACT_OK);
        let c = dial(&srv).await;
        c.new_cond_order(cond_order(cond))
            .await
            .expect("new_cond_order");
        assert_eq!(one_transact(&srv)[16], want_byte, "{cond}");
    }
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    for cond in ["Last", "Bogus"] {
        expect_invalid(
            c.new_cond_order(cond_order(cond)).await.unwrap_err(),
            "Incorrect condition type.",
        );
    }
    expect_unsupported(
        c.new_cond_order(cond_order("Time")).await.unwrap_err(),
        &["not recovered"],
    );
    expect_invalid(
        c.new_cond_order(cond_order("")).await.unwrap_err(),
        "You have to specify condition type.",
    );
    let mut o = cond_order("Bid");
    o.valid_after = None;
    expect_invalid(
        c.new_cond_order(o).await.unwrap_err(),
        "Cannot find validafter param.",
    );
    let mut o = cond_order("Bid");
    o.valid_before = None;
    expect_invalid(
        c.new_cond_order(o).await.unwrap_err(),
        "Cannot find validbefore param.",
    );
    let mut o = cond_order("Bid");
    o.buy_sell = 0;
    expect_invalid(
        c.new_cond_order(o).await.unwrap_err(),
        "Buisell can be only 'B' or 'S'.",
    );
    let mut o = cond_order("Bid");
    o.broker_ref = "r".into();
    expect_unsupported(c.new_cond_order(o).await.unwrap_err(), &["brokerref"]);
    assert!(transacts(&srv).is_empty());
}

/// The decoder filters of stop order updates: status-only updates pass; foreign, unknown and
/// negative client ids and secid 0xffff are dropped; unknown mask bits never abort the poll.
#[tokio::test]
async fn stop_order_decode_filter() {
    const R_STOP: u8 = 0x54;
    let srv = Arc::new(order_server());
    let c = dial(&srv).await;
    let poll = async |body: Vec<u8>| {
        srv.queue_main(sized_record(R_STOP, &body));
        let (events, _) = c.poll().await.expect("poll");
        events
            .into_iter()
            .filter(|e| matches!(e, Event::StopOrder(_)))
            .count()
    };
    // Transaction 1, mask 1 (status only), status 2.
    assert_eq!(poll(vec![0x10, 0x10, 0x02]).await, 1, "status-only");
    // Transaction 2, mask 0x400 (client), then the client id.
    let with_client = |id: Vec<u8>| [vec![0x20], pack_uint(0x400), id].concat();
    assert_eq!(
        poll(with_client(pack_uint(tail_client().0))).await,
        1,
        "own client"
    );
    assert_eq!(poll(with_client(pack_uint(999))).await, 0, "unknown client");
    assert_eq!(
        poll(with_client(vec![0x18])).await,
        0,
        "negative client id (-1)"
    );
    // Transaction 3, mask 0x100 (secid), secid 0xffff.
    assert_eq!(
        poll([vec![0x30], pack_uint(0x100), vec![0xff, 0xff]].concat()).await,
        0,
        "secid 0xffff"
    );
    // Transaction 4, mask 0x80: dropped or reported, but never an error.
    assert_eq!(
        poll([vec![0x40], pack_uint(0x80), vec![0]].concat()).await,
        1,
        "mask 0x80"
    );
}

fn rps_order() -> NewRpsOrder {
    let mut o = NewRpsOrder::default();
    o.symbol = sber();
    o.client = "TESTCLIEN".into();
    o.buy_sell = b'B';
    o.price = dec(100, 0);
    o.quantity = 1;
    o
}

fn repo_order() -> NewRepoOrder {
    let mut o = NewRepoOrder::default();
    o.symbol = sber();
    o.client = "TESTCLIEN".into();
    o.buy_sell = b'B';
    o.price = dec(100, 0);
    o.quantity = 1;
    o.repo_term = 1;
    o.repo_rate = dec(10, 0);
    o
}

/// The four O payloads (newrpsorder, newrepoorder and the cancel pair), byte-exact, built
/// literally (not by patching the fixture) and compared with the fixtures too.
#[tokio::test]
async fn rps_payloads() {
    let client = pack_uint(tail_client().0);
    let head = |kind: u8| {
        let mut w = vec![kind, 0, 26, 0, 37];
        w.extend(client.clone());
        w.extend([b'B', 0]);
        w.extend([0; 11]);
        w
    };
    let mut rps = head(0x04);
    rps.extend(pack_uint(10000));
    rps.extend(pack_uint(1));
    rps.extend([0; 5]);
    let mut repo = head(0x0e);
    repo.extend(pack_uint(1)); // repoterm
    repo.extend([0, 0]);
    repo.extend(pack_uint(1000)); // reporate 10 * 100
    repo.extend(pack_uint(10000)); // price
    repo.extend(pack_uint(1)); // quantity
    repo.extend(pack_uint(100).repeat(3)); // discounts 1.00
    repo.push(b'N');
    repo.extend([0, 0]);

    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    assert_eq!(
        c.new_rps_order(rps_order()).await.unwrap(),
        TransactionId(1)
    );
    assert_eq!(
        c.new_repo_order(repo_order()).await.unwrap(),
        TransactionId(1)
    );
    assert_eq!(
        c.cancel_neg_deal(TransactionId(1)).await.unwrap(),
        TransactionId(1)
    );
    assert_eq!(c.cancel_report(1).await.unwrap(), TransactionId(1));
    let got = transacts(&srv);
    assert_eq!(got.len(), 4, "{got:x?}");
    assert_eq!(got[0], rps);
    assert_eq!(got[1], repo);
    assert_eq!(got[0], with_client("rps-transact-newrpsorder.hex", 5));
    assert_eq!(got[1], with_client("rps-transact-newrepoorder.hex", 5));
    // cancelnegdeal and cancelreport4 share the O payload 08 10.
    assert_eq!(got[2], [0x08, 0x10]);
    assert_eq!(got[3], [0x08, 0x10]);
    assert_eq!(got[2], fixture("records/testdata/rps-transact-cancel.hex"));
}

/// The DLL local texts and the explicit I errors of the unrecovered layouts; nothing is sent.
#[tokio::test]
async fn rps_errors() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    let mut o = rps_order();
    o.buy_sell = b'X';
    expect_invalid(
        c.new_rps_order(o).await.unwrap_err(),
        "Buisell can be only 'B' or 'S'.",
    );
    let mut o = repo_order();
    o.buy_sell = 0;
    expect_invalid(
        c.new_repo_order(o).await.unwrap_err(),
        "Buisell can be only 'B' or 'S'.",
    );
    let mut o = rps_order();
    o.client = "NOPE".into();
    expect_invalid(
        c.new_rps_order(o).await.unwrap_err(),
        "Wrong client specifited.",
    );
    let mut o = repo_order();
    o.client = "NOPE".into();
    expect_invalid(
        c.new_repo_order(o).await.unwrap_err(),
        "Wrong client specifited.",
    );
    let mut o = rps_order();
    o.symbol = Symbol::new("TQBR", "NOPE");
    expect_invalid(
        c.new_rps_order(o).await.unwrap_err(),
        "transaq: unknown security TQBR:NOPE",
    );
    expect_unsupported(
        c.new_mrepo_order(repo_order()).await.unwrap_err(),
        &["newmrepoorder payload layout is not recovered (I)"],
    );
    expect_unsupported(
        c.new_report("leg").await.unwrap_err(),
        &["newreport4 payload layout is not recovered (I)"],
    );
    assert!(transacts(&srv).is_empty());
}

/// The fields whose payload layout is known: repoterm, reporate (x100), the start, lower and
/// upper discounts (x100) and blocksecurities.
#[tokio::test]
async fn repo_order_fields_payload() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    let mut o = repo_order();
    o.repo_term = 3;
    o.repo_rate = dec(125, 1); // 12.5
    o.start_disc = dec(2, 0);
    o.lower_disc = dec(5, 1); // 0.5
    o.upper_disc = dec(3, 0);
    o.block = b'Y';
    c.new_repo_order(o).await.expect("new_repo_order");
    let mut want = vec![0x0e, 0, 26, 0, 37];
    want.extend(pack_uint(tail_client().0));
    want.extend([b'B', 0]);
    want.extend([0; 11]);
    want.extend(pack_uint(3));
    want.extend([0, 0]);
    want.extend(pack_uint(1250));
    want.extend(pack_uint(10000));
    want.extend(pack_uint(1));
    want.extend(pack_uint(200));
    want.extend(pack_uint(50));
    want.extend(pack_uint(300));
    want.push(b'Y');
    want.extend([0, 0]);
    assert_eq!(one_transact(&srv), want);
}

fn change_server(reply: Vec<u8>) -> Arc<Server> {
    let srv = order_server();
    srv.handle(RQ_CHANGE_PWD, move |_| (REPLY_FLAGS, reply.clone()));
    Arc::new(srv)
}

fn change_requests(srv: &Server) -> Vec<Vec<u8>> {
    srv.requests()
        .into_iter()
        .filter(|r| r.typ == RQ_CHANGE_PWD)
        .map(|r| r.payload)
        .collect()
}

/// The O payload is byte-exact and a success reply returns Ok.
#[tokio::test]
async fn change_password_command() {
    let srv = change_server(fixture("session/testdata/changepwd-reply-ok.hex"));
    let c = dial(&srv).await;
    c.change_password("OldPass2!", "TestPass1!")
        .await
        .expect("change_password");
    assert_eq!(
        change_requests(&srv),
        [fixture("session/testdata/changepwd-request.hex")]
    );
}

/// Status 1 and status 2 + C-string become the DLL texts and are not fatal.
#[tokio::test]
async fn change_password_reply_errors() {
    for (file, want) in [
        ("changepwd-reply-wrong-old.hex", "Wrong oldpass specified."),
        ("changepwd-reply-error.hex", "Server says: bad password"),
    ] {
        let srv = change_server(fixture(&format!("session/testdata/{file}")));
        let c = dial(&srv).await;
        let err = c
            .change_password("OldPass2!", "TestPass1!")
            .await
            .unwrap_err();
        assert!(matches!(&err, Error::ServerText(t) if t == want), "{err:?}");
        // The session still works.
        c.poll().await.expect("poll after a refused change");
        assert_eq!(change_requests(&srv).len(), 1);
    }
}

/// The DLL local validation texts; nothing is sent.
#[tokio::test]
async fn change_password_local_errors() {
    let srv = change_server(fixture("session/testdata/changepwd-reply-ok.hex"));
    let c = dial(&srv).await;
    let long = "a".repeat(21);
    for (old, new, want) in [
        ("", "X", "You have to specify old password"),
        ("X", "", "You have to specify new password"),
        (
            long.as_str(),
            "b",
            "Password cannot be longer than 20 characters.",
        ),
        (
            "OldPass2!",
            &long,
            "Password cannot be longer than 20 characters.",
        ),
        ("OldPass2!", "a;b", "Forbiden character: ';'"),
        ("SamePass", "SamePass", "The same passwords specified"),
    ] {
        expect_invalid(c.change_password(old, new).await.unwrap_err(), want);
    }
    assert!(change_requests(&srv).is_empty());
}

/// Waits for `run` to end and returns its error.
async fn run_error(c: &Client) -> Error {
    tokio::time::timeout(
        Duration::from_secs(10),
        c.run(RunOptions::with_rq_delay(Duration::from_millis(10)), |_| {
            Ok(())
        }),
    )
    .await
    .expect("run did not end")
    .unwrap_err()
}

/// An empty reply closes the session connection: a terminal failure, no recovery.
#[tokio::test]
async fn change_password_empty_reply_fatal() {
    let srv = change_server(Vec::new());
    let c = dial(&srv).await;
    let err = c
        .change_password("OldPass2!", "TestPass1!")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::ChangePasswordFatal), "{err:?}");
    assert_eq!(
        err.to_string(),
        "RQ_CHANGE_PWD: empty/incorrect server reply (fatal, connection closed)"
    );
    let again = c
        .change_password("OldPass2!", "TestPass1!")
        .await
        .unwrap_err();
    assert!(
        !matches!(again, Error::ChangePasswordFatal),
        "the connection was not closed: {again:?}"
    );
    assert_eq!(change_requests(&srv).len(), 1);
    assert!(matches!(run_error(&c).await, Error::ChangePasswordFatal));
    assert_eq!(
        count_requests(&srv, RQ_RELOGIN) + count_requests(&srv, RQ_RECOVER),
        0
    );
}

/// Status 3 and the trailing bytes of statuses 0 and 2 are rejected by the connection itself and
/// are terminal for the client: `run` ends with the fatal error and never recovers.
#[tokio::test]
async fn conn_change_password_malformed_end_to_end() {
    for (name, reply) in [
        ("status3", vec![3]),
        ("status2-trailing", vec![2, b'x', 0, 0]),
        ("status0-trailing", vec![0, 0]),
    ] {
        let srv = change_server(reply);
        let c = dial(&srv).await;
        let err = c
            .change_password("OldPass2!", "TestPass1!")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::ChangePasswordFatal), "{name}: {err:?}");
        assert!(
            matches!(run_error(&c).await, Error::ChangePasswordFatal),
            "{name}"
        );
        assert_eq!(
            count_requests(&srv, RQ_RELOGIN) + count_requests(&srv, RQ_RECOVER),
            0,
            "{name}"
        );
        assert!(srv.errors().is_empty(), "{name}: {:?}", srv.errors());
    }
}

/// After a failed reconnect detached the client every trading call fails with
/// `NotConnected` and sends nothing to the new server.
#[tokio::test]
async fn trading_calls_fail_not_connected_when_detached() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let first = Arc::new(order_server());
    let mut broken = Server::new();
    broken.startup = vec![0xff]; // not a dictionary: the load fails
    let broken = Arc::new(broken);
    let (d1, d2) = (first.dialer(), broken.dialer());
    let n = Arc::new(AtomicUsize::new(0));
    let mut cfg = ClientConfig::default();
    cfg.address = "testserver:0".into();
    cfg.login = TEST_LOGIN.into();
    cfg.password = TEST_PASSWORD.into();
    cfg.dial = Some(Arc::new(move |addr: String| {
        if n.fetch_add(1, Ordering::SeqCst) == 0 {
            d1(addr)
        } else {
            d2(addr)
        }
    }));
    let c = Client::dial(cfg).await.expect("dial");
    c.reconnect().await.unwrap_err();
    // The reset client store makes the identity lookup fail first, as in Go.
    expect_invalid(
        c.new_order(buy_order()).await.unwrap_err(),
        "transaq: unknown client \"TESTCLIEN\"",
    );
    assert!(matches!(
        c.cancel_order(TransactionId(1)).await,
        Err(Error::NotConnected)
    ));
    assert!(matches!(
        c.cancel_stop_order(TransactionId(1)).await,
        Err(Error::NotConnected)
    ));
    expect_invalid(
        c.new_rps_order(rps_order()).await.unwrap_err(),
        "Wrong client specifited.",
    );
    assert!(matches!(
        c.cancel_neg_deal(TransactionId(1)).await,
        Err(Error::NotConnected)
    ));
    assert!(matches!(
        c.change_password("a", "b").await,
        Err(Error::NotConnected)
    ));
    assert_eq!(count_requests(&broken, RQ_TRANSACT), 0);
    assert_eq!(count_requests(&broken, RQ_CHANGE_PWD), 0);
}

/// Go truncates an over-precise price toward zero when it rescales to the pit decimals
/// (100.005 and 100.009 are both 100.00 on the wire), it never rounds.
#[tokio::test]
async fn new_order_price_truncates_toward_zero() {
    for units in [100_005, 100_009] {
        let srv = transact_server(&TRANSACT_OK);
        let c = dial(&srv).await;
        let mut o = buy_order();
        o.price = dec(units, 3);
        c.new_order(o).await.expect("new_order");
        let got = one_transact(&srv);
        let at = 6 + pack_uint(tail_client().0).len() + 2;
        assert_eq!(
            &got[at..at + 3],
            pack_uint(10000).as_slice(),
            "{units}: {got:x?}"
        );
    }
}

/// The order-modify fixture (a new order, then its cancellation) with the client id of the
/// first record replaced.
fn cancelled_order_records(client_id: u64) -> Vec<u8> {
    let raw = fixture("records/testdata/order-modify-inject.hex");
    let mut out = Vec::new();
    let mut at = 0;
    let mut first = true;
    while at < raw.len() {
        let len = usize::from(raw[at + 1]) << 8 | usize::from(raw[at + 2]);
        let body = &raw[at + 3..at + 3 + len];
        let mut body = body.to_vec();
        if first {
            let n = usize::from(body[5] & 7) + 1;
            let mut patched = body[..5].to_vec();
            patched.extend(pack_uint(client_id));
            patched.extend_from_slice(&body[5 + n..]);
            body = patched;
            first = false;
        }
        out.extend(sized_record(raw[at], &body));
        at += 3 + len;
    }
    out
}

/// makeordown is refused for an order that is no longer watching (here cancelled by 0x10), and
/// nothing is sent.
#[tokio::test]
async fn make_ord_own_refuses_a_cancelled_order() {
    let srv = order_server();
    srv.handle(RQ_MAKE_COND_OWN, |_| (REPLY_FLAGS, Vec::new()));
    let srv = Arc::new(srv);
    let c = dial(&srv).await;
    srv.queue_main(cancelled_order_records(tail_client().0));
    c.poll().await.expect("poll");
    let orders = c.orders();
    assert_eq!(orders.len(), 1, "{orders:?}");
    assert_ne!(orders[0].status, 1, "{orders:?}");
    let err = c.make_ord_own(orders[0].transaction_id).await.unwrap_err();
    assert!(matches!(err, Error::NotOwnCondOrder), "{err:?}");
    assert_eq!(count_requests(&srv, RQ_MAKE_COND_OWN), 0);
}

/// change_pass replaces the saved password: the next reconnect logs in with the new one (the
/// second server only accepts it).
#[tokio::test]
async fn reconnect_uses_the_changed_password() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let first = order_server();
    first.handle(RQ_CHANGE_PWD, |_| {
        (
            REPLY_FLAGS,
            fixture("session/testdata/changepwd-reply-ok.hex"),
        )
    });
    let first = Arc::new(first);
    let mut second = order_server();
    second.password = "TestPass1!".into();
    let second = Arc::new(second);
    let (d1, d2) = (first.dialer(), second.dialer());
    let n = Arc::new(AtomicUsize::new(0));
    let mut cfg = ClientConfig::default();
    cfg.address = "testserver:0".into();
    cfg.login = TEST_LOGIN.into();
    cfg.password = TEST_PASSWORD.into();
    cfg.dial = Some(Arc::new(move |addr: String| {
        if n.fetch_add(1, Ordering::SeqCst) == 0 {
            d1(addr)
        } else {
            d2(addr)
        }
    }));
    let c = Client::dial(cfg).await.expect("dial");
    c.change_password("OldPass2!", "TestPass1!")
        .await
        .expect("change_password");
    c.reconnect()
        .await
        .expect("reconnect with the new password");
    c.poll().await.expect("poll on the new session");
}

fn expect_invalid_contains(err: Error, parts: &[&str]) {
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    for part in parts {
        assert!(err.to_string().contains(part), "{err} lacks {part:?}");
    }
}

/// Final review I5 (a documented deviation from Go, which wraps): a price whose pit units or a
/// quantity that does not fit the 32-bit wire field, and a quantity that is not positive, are
/// refused with InvalidArgument before anything is sent, instead of being narrowed into another
/// valid-looking order.
#[tokio::test]
async fn order_values_that_do_not_fit_the_wire_are_refused() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    let too_big = 1i64 << 31;
    // 21474836.48 at 2 decimals is 2^31 units; i64::MAX overflows the rescale itself.
    for price in [
        dec(too_big, 2),
        dec(21_474_837, 0),
        dec(i64::MAX, 0),
        dec(-too_big - 1, 2),
    ] {
        let mut o = buy_order();
        o.price = price;
        expect_invalid_contains(
            c.new_order(o).await.unwrap_err(),
            &["neworder price", "32-bit"],
        );
    }
    for (q, part) in [(0, "positive"), (-1, "positive"), (too_big, "32-bit")] {
        let mut o = buy_order();
        o.quantity = q;
        expect_invalid_contains(
            c.new_order(o).await.unwrap_err(),
            &["neworder quantity", part],
        );
    }

    let mut o = stop_order(true, false);
    o.stop_loss.as_mut().unwrap().activation_price = dec(too_big, 2);
    expect_invalid_contains(
        c.new_stop_order(o).await.unwrap_err(),
        &["stop-loss activation price", "32-bit"],
    );
    let mut o = stop_order(true, false);
    o.stop_loss.as_mut().unwrap().order_price = dec(i64::MAX, 0);
    expect_invalid_contains(
        c.new_stop_order(o).await.unwrap_err(),
        &["stop-loss order price", "32-bit"],
    );
    let mut o = stop_order(true, false);
    o.stop_loss.as_mut().unwrap().quantity = too_big;
    expect_invalid_contains(
        c.new_stop_order(o).await.unwrap_err(),
        &["stop-loss quantity", "32-bit"],
    );
    let mut o = stop_order(false, true);
    o.take_profit.as_mut().unwrap().activation_price = dec(too_big, 2);
    expect_invalid_contains(
        c.new_stop_order(o).await.unwrap_err(),
        &["take-profit activation price", "32-bit"],
    );
    for (q, part) in [(0, "positive"), (too_big, "32-bit")] {
        let mut o = stop_order(false, true);
        o.take_profit.as_mut().unwrap().quantity = q;
        expect_invalid_contains(
            c.new_stop_order(o).await.unwrap_err(),
            &["take-profit quantity", part],
        );
    }

    let mut o = cond_order("Bid");
    o.price = dec(too_big, 2);
    expect_invalid_contains(
        c.new_cond_order(o).await.unwrap_err(),
        &["newcondorder price", "32-bit"],
    );
    let mut o = cond_order("Bid");
    o.cond_value = dec(too_big, 2);
    expect_invalid_contains(
        c.new_cond_order(o).await.unwrap_err(),
        &["newcondorder condvalue", "32-bit"],
    );
    let mut o = cond_order("Bid");
    o.quantity = 0;
    expect_invalid_contains(
        c.new_cond_order(o).await.unwrap_err(),
        &["newcondorder quantity", "positive"],
    );

    let mut o = rps_order();
    o.price = dec(too_big, 2);
    expect_invalid_contains(
        c.new_rps_order(o).await.unwrap_err(),
        &["newrpsorder price", "32-bit"],
    );
    let mut o = rps_order();
    o.quantity = 0;
    expect_invalid_contains(
        c.new_rps_order(o).await.unwrap_err(),
        &["newrpsorder quantity", "positive"],
    );
    let mut o = repo_order();
    o.quantity = too_big;
    expect_invalid_contains(
        c.new_repo_order(o).await.unwrap_err(),
        &["newrepoorder quantity", "32-bit"],
    );
    let mut o = repo_order();
    o.repo_rate = dec(too_big, 2);
    expect_invalid_contains(
        c.new_repo_order(o).await.unwrap_err(),
        &["newrepoorder reporate", "32-bit"],
    );
    let mut o = repo_order();
    o.repo_term = too_big;
    expect_invalid_contains(
        c.new_repo_order(o).await.unwrap_err(),
        &["newrepoorder repoterm", "32-bit"],
    );
    let mut o = repo_order();
    o.upper_disc = dec(i64::MAX, 0);
    expect_invalid_contains(
        c.new_repo_order(o).await.unwrap_err(),
        &["newrepoorder upperdisc", "32-bit"],
    );

    assert!(transacts(&srv).is_empty(), "{:x?}", transacts(&srv));
}

/// The largest values that still fit are sent unchanged: the checks only refuse what Go would
/// have wrapped.
#[tokio::test]
async fn order_values_at_the_wire_limit_are_sent() {
    let srv = transact_server(&TRANSACT_OK);
    let c = dial(&srv).await;
    let mut o = buy_order();
    o.price = dec(i64::from(i32::MAX), 2);
    o.quantity = i64::from(i32::MAX);
    c.new_order(o).await.expect("new_order at the limit");
    let mut want = vec![1, 0, 0, 26, 0, 37];
    want.extend(pack_uint(tail_client().0));
    want.extend([b'B', 0]);
    want.extend(pack_uint(i32::MAX as u64));
    want.extend(pack_uint(i32::MAX as u64));
    want.extend([0; 9]);
    assert_eq!(one_transact(&srv), want);
}
