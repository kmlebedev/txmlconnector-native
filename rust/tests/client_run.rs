//! Tests of `Client::poll`, `Client::run`, the event conversion and the subscriptions (ports of
//! `TestClientAllTrades`, `TestRunReportsUnknownRecord`, `client_securities_test.go`,
//! `client_subscribe_test.go` and `client_trades_test.go`).

mod common;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use txmlconnector_native::model::{Decimal, Event, Symbol, Timestamp, Trade};
use txmlconnector_native::testserver::Server;
use txmlconnector_native::{Client, ClientConfig, Error, RunOptions, Subscription};

use common::{
    TEST_LOGIN, TEST_PASSWORD, client_snapshot, count_requests, fixture, new_run_server,
    sec_new_record, subscribe_payloads, tail_client, trade_with_client,
};

const RQ_MAIN: u8 = 5;
const RQ_TIME: u8 = 50;
const RQ_SEC_SPEC: u8 = 15;
const TIMEOUT: Duration = Duration::from_secs(10);

fn config(srv: &Arc<Server>) -> ClientConfig {
    let mut cfg = ClientConfig::default();
    cfg.address = "testserver:0".into();
    cfg.login = TEST_LOGIN.into();
    cfg.password = TEST_PASSWORD.into();
    cfg.dial = Some(srv.dialer());
    cfg
}

async fn dial(srv: &Arc<Server>) -> Client {
    Client::dial(config(srv)).await.expect("dial")
}

/// A server with the demo dictionaries and snapshot whose first RQ_MAIN after RQ_SUBSCRIBE
/// answers `after_subscribe` (Go `marketServer`).
fn market_server(after_subscribe: Vec<u8>) -> Arc<Server> {
    let mut srv = Server::new();
    srv.startup = fixture("records/testdata/startup-demo.hex");
    srv.snapshot = fixture("records/testdata/main1-demo.hex.gz");
    srv.after_subscribe = after_subscribe;
    Arc::new(srv)
}

fn sym(board: &str, code: &str) -> Symbol {
    Symbol::new(board, code)
}

fn all_trades(symbols: Vec<Symbol>) -> Subscription {
    let mut sub = Subscription::new();
    sub.all_trades = symbols;
    sub
}

/// Runs the client in the background and forwards every batch of events.
fn spawn_run(
    c: &Client,
    delay: Duration,
) -> (
    tokio::task::JoinHandle<txmlconnector_native::Result<()>>,
    mpsc::Receiver<Vec<Event>>,
) {
    let (tx, rx) = mpsc::channel();
    let c = c.clone();
    let task = tokio::spawn(async move {
        c.run(RunOptions::with_rq_delay(delay), move |events| {
            let _ = tx.send(events);
            Ok(())
        })
        .await
    });
    (task, rx)
}

/// Waits (without blocking the runtime) for the next batch.
/// The next batch that has events (replies without events call the handler with an empty one).
async fn next_nonempty_batch(rx: &mpsc::Receiver<Vec<Event>>) -> Vec<Event> {
    loop {
        let b = next_any_batch(rx).await;
        if !b.is_empty() {
            return b;
        }
    }
}

async fn next_any_batch(rx: &mpsc::Receiver<Vec<Event>>) -> Vec<Event> {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        match rx.try_recv() {
            Ok(b) => return b,
            Err(mpsc::TryRecvError::Empty) => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "no batch within {TIMEOUT:?}"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err(e) => panic!("run ended: {e}"),
        }
    }
}

#[tokio::test]
async fn client_all_trades() {
    let srv = market_server(fixture("records/testdata/alltrades-inject1.hex"));
    let c = dial(&srv).await;
    assert_eq!(c.securities().len(), 499);
    assert_eq!(c.server_tz(), "Russian Standard Time");
    c.subscribe_all_trades(&[sym("TQBR", "SBER"), sym("TQBR", "GAZP")])
        .await
        .unwrap();
    // SBER, GAZP on board 37, alltrades.
    assert_eq!(subscribe_payloads(&srv), ["001a002504017b002504"]);

    let (events, _more) = c.poll().await.unwrap();
    let trades: Vec<&Trade> = events
        .iter()
        .filter_map(|e| match e {
            Event::Trade(t) => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(trades.len(), 5);
    let (sber, gazp, vtbr) = (trades[0], trades[2], trades[4]);
    // 03.11.2026 23:53:20 MSK in the DLL output is 20:53:20 UTC.
    assert_eq!(sber.sec_code, "SBER");
    assert_eq!(sber.board, "TQBR");
    assert_eq!(sber.trade_no, 9_000_000_001);
    assert_eq!(sber.price, Decimal::new(30512, 2));
    assert_eq!(sber.quantity, 3);
    assert_eq!(sber.period, b'B');
    assert_eq!(sber.buy_sell, 0);
    assert_eq!(sber.time, Timestamp::from_civil(2026, 11, 3, 20, 53, 20, 0));
    assert_eq!(gazp.sec_code, "GAZP");
    assert!(gazp.has_open_interest && gazp.open_interest == 777);
    assert_eq!(
        gazp.time,
        Timestamp::from_civil(2026, 11, 3, 20, 53, 22, 250_000_000)
    );
    // VTBR is not in the 499-security fixture.
    assert!(vtbr.sec_code.is_empty() && vtbr.sec_id == 889, "{vtbr:?}");
    assert_eq!(
        c.wall_time(sber),
        Timestamp::from_civil(2026, 11, 3, 23, 53, 20, 0)
    );
    assert_eq!(c.stats().trades, 5);

    c.unsubscribe_all_trades(&[sym("TQBR", "GAZP")])
        .await
        .unwrap();
    assert_eq!(subscribe_payloads(&srv)[1..], ["017b002500"]);
    let err = c
        .subscribe_all_trades(&[sym("TQBR", "NOPE")])
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "unknown security TQBR:NOPE");
    c.close().await.unwrap();
}

/// Review Focus 3: a record without a known layout ends decoding of its payload, the events
/// before it are delivered, the tail is reported as `UnknownRecord` and polling goes on.
#[tokio::test]
async fn run_reports_unknown_record() {
    let known = fixture("records/testdata/alltrades-inject2.hex");
    let tail = [0x7f, 1, 2, 3];
    let payload = [known.as_slice(), &tail].concat();
    let srv = market_server(payload.clone());
    let c = dial(&srv).await;
    c.subscribe_all_trades(&[sym("TQBR", "SBER")])
        .await
        .unwrap();

    let (task, rx) = spawn_run(&c, Duration::from_millis(10));
    let events = next_nonempty_batch(&rx).await;
    assert!(events.len() >= 2, "{} events", events.len());
    match events.last().unwrap() {
        Event::UnknownRecord(u) => {
            assert_eq!(u.tag, 0x7f);
            assert_eq!(u.offset, known.len() as i64);
            assert_eq!(u.payload, [0x7f, 1, 2, 3]);
        }
        other => panic!("last event = {other:?}, want UnknownRecord"),
    }
    for e in &events[..events.len() - 1] {
        assert!(matches!(e, Event::Trade(_)), "{e:?} before the unknown");
    }
    let st = c.stats();
    assert_eq!((st.unknown_records, st.last_unknown_tag), (1, 0x7f));

    // Polling continues: another RQ_MAIN follows.
    let at_first = count_requests(&srv, RQ_MAIN);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while count_requests(&srv, RQ_MAIN) <= at_first {
        assert!(
            tokio::time::Instant::now() < deadline,
            "run stopped polling after the unknown record"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    task.abort();
    let _ = task.await;
    c.close().await.unwrap();
}

/// Review Focus 4 (Go `TestConcurrentRequestsDuringRun`): other requests complete while `run`
/// polls, and they really interleave with the polls on the wire. The server delays every
/// RQ_MAIN reply so a poll is always outstanding, the requests start only after `run` polled,
/// and the handler uses the client (`stats`) while the loop is going.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_requests_during_run() {
    let srv = new_run_server();
    srv.set_main_delay(Duration::from_millis(20));
    let c = dial(&srv).await;
    let loaded_mains = count_requests(&srv, RQ_MAIN);
    let (tx, rx) = mpsc::channel();
    let run_task = {
        let c = c.clone();
        tokio::spawn(async move {
            let handler_client = c.clone();
            c.run(
                RunOptions::with_rq_delay(Duration::from_millis(10)),
                move |events| {
                    // The handler may call Client methods while the loop runs.
                    let _ = tx.send((events.len(), handler_client.stats().polls));
                    Ok(())
                },
            )
            .await
        })
    };
    // Start the requests once run has polled and a second poll is on the way.
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while count_requests(&srv, RQ_MAIN) < loaded_mains + 2 {
        assert!(tokio::time::Instant::now() < deadline, "run never polled");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let target_mains = count_requests(&srv, RQ_MAIN) + 4;
    let work = async {
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let c = c.clone();
            let srv = Arc::clone(&srv);
            tasks.push(tokio::spawn(async move {
                // At least 10 requests each, and keep going until run has polled several more
                // times, so the requests span real poll cycles.
                let mut calls = 0;
                while calls < 10 || count_requests(&srv, RQ_MAIN) < target_mains {
                    c.server_time_difference().await?;
                    calls += 1;
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                Ok::<(), Error>(())
            }));
        }
        for t in tasks {
            t.await.expect("task panicked").expect("request failed");
        }
    };
    tokio::time::timeout(TIMEOUT, work)
        .await
        .expect("requests did not finish while run was polling");
    assert!(!run_task.is_finished(), "run ended early");
    // The handler ran (an empty reply still calls it) and stats were readable from it.
    assert!(rx.try_recv().is_ok(), "the handler was never called");
    let frames: Vec<u8> = srv
        .requests()
        .into_iter()
        .skip_while(|r| r.typ != RQ_MAIN)
        .map(|r| r.typ)
        .filter(|t| *t == RQ_MAIN || *t == RQ_TIME)
        .collect();
    let first_time = frames.iter().position(|t| *t == RQ_TIME).unwrap();
    let last_time = frames.iter().rposition(|t| *t == RQ_TIME).unwrap();
    let mains_between = frames[first_time..=last_time]
        .iter()
        .filter(|t| **t == RQ_MAIN)
        .count();
    assert!(
        mains_between >= 2,
        "polls did not interleave with the requests: {mains_between} RQ_MAIN between the first \
         and last RQ_TIME"
    );
    let first_main = frames.iter().position(|t| *t == RQ_MAIN).unwrap();
    let last_main = frames.iter().rposition(|t| *t == RQ_MAIN).unwrap();
    assert!(
        frames[first_main..=last_main].contains(&RQ_TIME),
        "no RQ_TIME between two RQ_MAINs: {frames:?}"
    );
    assert!(c.stats().polls >= 2);
    run_task.abort();
    let _ = run_task.await;
    c.close().await.unwrap();
}

/// A reply without events still calls the handler, with an empty batch (Go `Run`).
#[tokio::test]
async fn run_calls_handler_on_every_reply() {
    let srv = new_run_server();
    let c = dial(&srv).await;
    let (task, rx) = spawn_run(&c, Duration::from_millis(10));
    // Quiet server: every reply is empty, and the handler still gets each of them.
    for _ in 0..3 {
        let batch = next_any_batch(&rx).await;
        assert!(batch.is_empty(), "{batch:?}");
    }
    task.abort();
    let _ = task.await;
    c.close().await.unwrap();
}

/// A handler error ends `run` and is returned as `Error::Handler`.
#[tokio::test]
async fn run_returns_handler_error() {
    let srv = market_server(fixture("records/testdata/alltrades-inject2.hex"));
    let c = dial(&srv).await;
    c.subscribe_all_trades(&[sym("TQBR", "SBER")])
        .await
        .unwrap();
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&calls);
    let res = tokio::time::timeout(
        TIMEOUT,
        c.run(
            RunOptions::with_rq_delay(Duration::from_millis(10)),
            move |events| {
                seen.lock().unwrap().push(events.len());
                Err("stop".into())
            },
        ),
    )
    .await
    .expect("run did not end");
    match res {
        Err(Error::Handler(e)) => assert_eq!(e.to_string(), "stop"),
        other => panic!("run = {other:?}"),
    }
    {
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0] > 0, "the trades batch was expected first");
    }
    c.close().await.unwrap();
}

/// After a night restart R_SEC_NEW keeps arriving after the dial: `run` reports those
/// securities as one `SecuritiesAdded` per reply, ahead of the other events of the reply, and
/// never repeats the securities the dial loaded.
#[tokio::test]
async fn run_reports_securities_added() {
    let mut srv = Server::new();
    srv.startup = fixture("records/testdata/startup-demo.hex");
    srv.snapshot = fixture("records/testdata/main1-demo.hex.gz");
    srv.after_subscribe = sec_new_record("GAZP", 60000);
    let srv = Arc::new(srv);
    let c = dial(&srv).await;
    let loaded = c.securities().len();
    c.subscribe_all_trades(&[sym("TQBR", "SBER")])
        .await
        .unwrap();

    let (task, rx) = spawn_run(&c, Duration::from_millis(10));
    let batch = next_nonempty_batch(&rx).await;
    match &batch[0] {
        Event::SecuritiesAdded(a) => {
            assert_eq!(a.items.len(), 1, "{:?}", a.items);
            assert_eq!(a.items[0].sec_id, 60000);
            assert_eq!(a.items[0].sec_code, "GAZP");
        }
        other => panic!("first event = {other:?}, want SecuritiesAdded"),
    }
    assert_eq!(c.securities().len(), loaded + 1);
    // Further polls carry no new R_SEC_NEW: no second event.
    tokio::time::sleep(Duration::from_millis(150)).await;
    while let Ok(more) = rx.try_recv() {
        assert!(
            !more.iter().any(|e| matches!(e, Event::SecuritiesAdded(_))),
            "second SecuritiesAdded: {more:?}"
        );
    }
    task.abort();
    let _ = task.await;
    c.close().await.unwrap();
}

/// A reply with a decode failure after good records: `poll_partial` keeps the events before
/// the failure (Go `Poll` returns them with the error), `poll` returns only the error.
#[tokio::test]
async fn poll_returns_partial_events_with_the_error() {
    let mut payload = fixture("records/testdata/alltrades-inject2.hex");
    // A truncated R_ALLTRADE record (tag 0x08, size 2, body cut short) is malformed.
    payload.extend_from_slice(&[0x08, 0x00, 0x02, 0x00, 0x1a]);
    let srv = market_server(payload);
    let c = dial(&srv).await;
    c.subscribe_all_trades(&[sym("TQBR", "SBER")])
        .await
        .unwrap();
    let polled = c.poll_partial().await;
    assert!(polled.error.is_some(), "no error: {polled:?}");
    assert!(
        polled.events.iter().any(|e| matches!(e, Event::Trade(_))),
        "the events before the failure were dropped: {:?}",
        polled.events
    );
    c.close().await.unwrap();

    let srv = market_server({
        let mut p = fixture("records/testdata/alltrades-inject2.hex");
        p.extend_from_slice(&[0x08, 0x00, 0x02, 0x00, 0x1a]);
        p
    });
    let c = dial(&srv).await;
    c.subscribe_all_trades(&[sym("TQBR", "SBER")])
        .await
        .unwrap();
    assert!(c.poll().await.is_err());
    c.close().await.unwrap();
}

/// The RQ_SUBSCRIBE masks of the live capture (r8): quotations 0x01, alltrades+quotations
/// 0x05, unsubscribe 0x00, sent as W secid, W board, B mask.
#[tokio::test]
async fn subscribe_masks_match_dll() {
    let srv = new_run_server();
    let c = dial(&srv).await;
    let sber = sym("TQBR", "SBER");
    let mut quotations = Subscription::new();
    quotations.quotations = vec![sber.clone()];
    let steps: [(&str, bool, Subscription, &str); 4] = [
        (
            "quotations mask 0x01",
            true,
            quotations.clone(),
            "001a002501",
        ),
        (
            "alltrades+quotations mask 0x05",
            true,
            all_trades(vec![sber.clone()]),
            "001a002505",
        ),
        (
            "unsubscribe quotations mask 0x04",
            false,
            quotations,
            "001a002504",
        ),
        (
            "unsubscribe alltrades mask 0x00",
            false,
            all_trades(vec![sber]),
            "001a002500",
        ),
    ];
    for (name, on, sub, want) in steps {
        if on {
            c.subscribe(&sub).await.unwrap();
        } else {
            c.unsubscribe(&sub).await.unwrap();
        }
        assert_eq!(subscribe_payloads(&srv).last().unwrap(), want, "{name}");
    }
    c.close().await.unwrap();
}

/// The RQ_SUBSCRIBE masks of the r10 capture: quotes 0x02, alltrades+quotes 0x06, and the
/// unsubscribe form.
#[tokio::test]
async fn subscribe_quotes_mask() {
    let srv = new_run_server();
    let c = dial(&srv).await;
    let sber = sym("TQBR", "SBER");
    let mut quotes = Subscription::new();
    quotes.quotes = vec![sber.clone()];
    c.subscribe(&quotes).await.unwrap();
    assert_eq!(subscribe_payloads(&srv).last().unwrap(), "001a002502");
    c.subscribe_all_trades(&[sber]).await.unwrap();
    assert_eq!(subscribe_payloads(&srv).last().unwrap(), "001a002506");
    c.unsubscribe(&quotes).await.unwrap();
    assert_eq!(subscribe_payloads(&srv).last().unwrap(), "001a002504");
    c.close().await.unwrap();
}

/// RQ_SEC_SPEC follows a successful subscribe only, never an unsubscribe, and a failing spec
/// refresh does not fail the subscribe.
#[tokio::test]
async fn subscribe_requests_specs_best_effort() {
    let mut srv = Server::new();
    srv.startup = fixture("records/testdata/startup-demo.hex");
    srv.snapshot = fixture("records/testdata/main1-demo.hex.gz");
    srv.sec_spec_error = true;
    let srv = Arc::new(srv);
    let c = dial(&srv).await;
    let sber = sym("TQBR", "SBER");
    c.subscribe_all_trades(&[sber.clone(), sym("TQBR", "GAZP")])
        .await
        .unwrap();
    assert_eq!(count_requests(&srv, RQ_SEC_SPEC), 1);
    let spec = srv
        .requests()
        .into_iter()
        .find(|r| r.typ == RQ_SEC_SPEC)
        .unwrap();
    // The reverse order of the symbols: GAZP (379), then SBER (26).
    assert_eq!(hex::encode(spec.payload), "017b001a");
    c.unsubscribe_all_trades(&[sber]).await.unwrap();
    assert_eq!(count_requests(&srv, RQ_SEC_SPEC), 1);
    c.close().await.unwrap();
}

/// S (production 2026-11-05): the DLL accepts `subscribe` for a secid it does not know. The
/// native client resolves secids through the catalog: an unknown one is `None` (the connector
/// layer then accepts it), and an unknown symbol is rejected before anything is sent.
#[tokio::test]
async fn subscribe_unknown_sec_id_is_accepted() {
    let mut srv = Server::new();
    srv.startup = fixture("records/testdata/startup-demo.hex");
    srv.snapshot = client_snapshot();
    let srv = Arc::new(srv);
    let c = dial(&srv).await;
    assert_eq!(c.symbol_by_sec_id(65000), None);
    assert_eq!(c.symbol_by_sec_id(26), Some(sym("TQBR", "SBER")));
    let err = c
        .subscribe_all_trades(&[sym("TQBR", "NOPE")])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    assert!(subscribe_payloads(&srv).is_empty());
    c.close().await.unwrap();
}

/// The O filter: another numeric client's trade is dropped, the own trade is delivered.
#[tokio::test]
async fn client_trades_filter() {
    let (id, _) = tail_client();
    let own = trade_with_client(id);
    let foreign = trade_with_client(id + 12345);
    let mut srv = Server::new();
    srv.startup = fixture("records/testdata/startup-demo.hex");
    srv.snapshot = client_snapshot();
    let srv = Arc::new(srv);
    let c = dial(&srv).await;
    c.subscribe_all_trades(&[sym("TQBR", "SBER")])
        .await
        .unwrap();
    srv.queue_main([foreign, own].concat());
    let (task, rx) = spawn_run(&c, Duration::from_millis(10));
    let batch = next_nonempty_batch(&rx).await;
    let trades: Vec<_> = batch
        .iter()
        .filter_map(|e| match e {
            Event::ClientTrade(t) => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(trades.len(), 1, "{batch:?}");
    let t = trades[0];
    assert_eq!(t.client, "TESTCLIEN");
    assert_eq!(t.sec_code, "SBER");
    assert_eq!(t.quantity, 4444);
    assert_eq!(t.trade_no, 2222);
    task.abort();
    let _ = task.await;
    c.close().await.unwrap();
}

/// Two trades in one RQ_MAIN reply produce two events.
#[tokio::test]
async fn client_trades_multi() {
    let (id, _) = tail_client();
    let rec = trade_with_client(id);
    let mut srv = Server::new();
    srv.startup = fixture("records/testdata/startup-demo.hex");
    srv.snapshot = client_snapshot();
    let srv = Arc::new(srv);
    let c = dial(&srv).await;
    c.subscribe_all_trades(&[sym("TQBR", "SBER")])
        .await
        .unwrap();
    srv.queue_main([rec.clone(), rec].concat());
    let (events, _) = c.poll().await.unwrap();
    let n = events
        .iter()
        .filter(|e| matches!(e, Event::ClientTrade(_)))
        .count();
    assert_eq!(n, 2, "{events:?}");
    c.close().await.unwrap();
}
