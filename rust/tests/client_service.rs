//! Tests of the `Client` service surface (ports of `native/client_service_test.go`, without the
//! Connector tests): dial and load, the config rules, and the service methods.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use txmlconnector_native::model::Event;
use txmlconnector_native::testserver::Server;
use txmlconnector_native::{Client, ClientConfig, Error};

use common::{TEST_LOGIN, TEST_PASSWORD, new_run_server, new_startup_server, now_secs, time_reply};

const RQ_PWD: u8 = 46;
const RQ_TIME: u8 = 50;
const RQ_LOGOUT: u8 = 2;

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

/// The server answers RQ_TIME with `now + offset_secs` as a fake UTC wall clock.
fn time_server(offset_secs: i64) -> Arc<Server> {
    let srv = new_startup_server();
    srv.handle(RQ_TIME, move |_| {
        (
            txmlconnector_native::testserver::REPLY_FLAGS,
            time_reply(now_secs() + offset_secs),
        )
    });
    Arc::new(srv)
}

#[tokio::test]
async fn server_time_difference() {
    // The host is at UTC+5 (set explicitly: the test must not depend on the machine zone) and
    // the server clock is 2 s behind the host wall clock.
    let srv = time_server(5 * 3600 - 2);
    let mut cfg = config(&srv);
    cfg.local_utc_offset_secs = Some(5 * 3600);
    let c = Client::dial(cfg).await.unwrap();
    assert_eq!(c.server_tz(), "Russian Standard Time");
    let diff = c.server_time_difference().await.unwrap();
    assert!(diff.negative, "{diff:?}");
    let secs = diff.signed_secs();
    assert!(
        (-3..=-1).contains(&secs),
        "ServerTimeDifference = {secs}s, want -2s +-1s"
    );
    c.close().await.unwrap();
}

#[tokio::test]
async fn server_time_difference_local_wall() {
    // A server reporting exactly the local wall clock gives about 0 on any host zone: the
    // difference compares wall clocks, never the host offset.
    for offset in [0, 5 * 3600, -(7 * 3600)] {
        let srv = time_server(offset);
        let mut cfg = config(&srv);
        cfg.local_utc_offset_secs = Some(offset as i32);
        let c = Client::dial(cfg).await.unwrap();
        let diff = c.server_time_difference().await.unwrap();
        let secs = diff.signed_secs();
        assert!(
            (-1..=1).contains(&secs),
            "offset {offset}: diff {secs}s, want 0 +-1s"
        );
        c.close().await.unwrap();
    }
    let srv = time_server(0);
    let mut cfg = config(&srv);
    cfg.local_utc_offset_secs = Some(0);
    let c = Client::dial(cfg).await.unwrap();
    let secs = c.server_time_difference().await.unwrap().signed_secs();
    assert!((-1..=1).contains(&secs), "{secs}");
    // The RQ_TIME of the load plus the one of the call.
    let n = srv.requests().iter().filter(|r| r.typ == RQ_TIME).count();
    assert_eq!(n, 2);
}

#[tokio::test]
async fn service_commands_use_the_cache() {
    let srv = Arc::new(new_startup_server());
    let c = dial(&srv).await;
    assert_eq!(c.server_id(), 7);
    let markets = c.markets();
    assert_eq!(markets.len(), 9);
    assert!(
        markets[0].id == 15 && markets[0].code == "ETS",
        "{:?}",
        markets[0]
    );
    let before = srv.requests().len();
    let _ = (c.server_id(), c.markets(), c.info(), c.server_tz());
    assert_eq!(
        srv.requests().len(),
        before,
        "accessors answer from the cache"
    );
}

#[tokio::test]
async fn connect_language_trailer() {
    for (language, want) in [("en", 1u8), ("ru", 0), ("", 0)] {
        let srv = Arc::new(new_startup_server());
        let mut cfg = config(&srv);
        cfg.language = language.into();
        let c = Client::dial(cfg).await.unwrap();
        let pwd = srv
            .requests()
            .into_iter()
            .rfind(|r| r.typ == RQ_PWD)
            .expect("the server saw no RQ_PWD");
        assert_eq!(*pwd.payload.last().unwrap(), want, "language {language:?}");
        c.close().await.unwrap();
    }
    // An unknown language is rejected before anything is dialed.
    let srv = Arc::new(new_startup_server());
    let mut cfg = config(&srv);
    cfg.language = "de".into();
    let err = Client::dial(cfg).await.expect_err("must fail");
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    assert_eq!(err.to_string(), "unknown language \"de\"");
    assert!(srv.requests().is_empty(), "nothing may be sent");
}

#[tokio::test]
async fn session_timeout_normalization() {
    // The server value (RQ_PWD): below 20 -> 20 s, 120 -> seconds, 120000 -> milliseconds.
    for (raw, want) in [(10, 20), (120, 120), (120_000, 120), (0, 120)] {
        let mut srv = new_startup_server();
        srv.session_timeout = raw;
        let srv = Arc::new(srv);
        let c = dial(&srv).await;
        assert_eq!(
            c.session_timeout(),
            Duration::from_secs(want),
            "server value {raw}"
        );
        c.close().await.unwrap();
    }
}

#[tokio::test]
async fn request_timeout_normalization() {
    // A request timeout not below the session window becomes half of it; here the server
    // window is 20 s (the raw value 20) and the request timeout 30 s.
    let mut srv = new_startup_server();
    srv.session_timeout = 20;
    let srv = Arc::new(srv);
    let mut cfg = config(&srv);
    cfg.request_timeout = Duration::from_secs(30);
    let c = Client::dial(cfg).await.unwrap();
    assert_eq!(c.request_timeout(), Duration::from_secs(10));
    c.close().await.unwrap();

    // 0 means the 20 s default (the window is 120 s); a smaller value is kept.
    let srv = Arc::new(new_startup_server());
    let c = dial(&srv).await;
    assert_eq!(c.request_timeout(), Duration::from_secs(20));
    c.close().await.unwrap();
    let mut cfg = config(&srv);
    cfg.request_timeout = Duration::from_secs(5);
    let c = Client::dial(cfg).await.unwrap();
    assert_eq!(c.request_timeout(), Duration::from_secs(5));
    c.close().await.unwrap();
}

#[tokio::test]
async fn session_timeout_override() {
    // ClientConfig::session_timeout drives the recovery window with the same normalization.
    for (override_, want) in [(5, 20), (30, 30), (0, 120)] {
        let srv = Arc::new(new_startup_server());
        let mut cfg = config(&srv);
        cfg.session_timeout = Duration::from_secs(override_);
        let c = Client::dial(cfg).await.unwrap();
        assert_eq!(
            c.session_timeout(),
            Duration::from_secs(want),
            "override {override_}s"
        );
        c.close().await.unwrap();
    }
}

#[tokio::test]
async fn dial_loads_demo_catalog() {
    let srv = new_run_server();
    let dictionaries = Arc::new(Mutex::new(0usize));
    let reported = Arc::new(Mutex::new(0usize));
    let logins = Arc::new(Mutex::new(Vec::new()));
    let mut cfg = config(&srv);
    {
        let dictionaries = Arc::clone(&dictionaries);
        cfg.on_dictionaries = Some(Arc::new(move |st| {
            assert_eq!(st.markets.len(), 9);
            *dictionaries.lock().unwrap() += 1;
        }));
        let reported = Arc::clone(&reported);
        cfg.on_securities = Some(Arc::new(move |secs| {
            *reported.lock().unwrap() += secs.len();
        }));
        let logins = Arc::clone(&logins);
        cfg.on_login = Some(Arc::new(move |info, request, window| {
            logins.lock().unwrap().push((info.sid(), request, window));
        }));
    }
    let c = Client::dial(cfg).await.unwrap();
    let secs = c.securities();
    assert_eq!(secs.len(), 499);
    assert_eq!(c.server_tz(), "Russian Standard Time");
    assert_eq!(*dictionaries.lock().unwrap(), 1);
    assert_eq!(
        *reported.lock().unwrap(),
        499,
        "on_securities covers the snapshot"
    );
    assert_eq!(
        *logins.lock().unwrap(),
        [(7, Duration::from_secs(20), Duration::from_secs(120))]
    );
    // The demo SBER on TQBR resolves in every way.
    let sber = secs
        .iter()
        .find(|s| s.sec_code == "SBER" && s.board == "TQBR")
        .expect("SBER");
    assert!(sber.active && sber.quotes_type == 1, "{sber:?}");
    assert!(
        sber.op_mask.use_credit && sber.op_mask.ioc && sber.op_mask.by_market,
        "{sber:?}"
    );
    let sym = c.symbol_by_board("TQBR", "SBER").expect("by board");
    assert_eq!(
        (sym.board.as_str(), sym.sec_code.as_str()),
        ("TQBR", "SBER")
    );
    assert_eq!(c.symbol_by_sec_id(sber.sec_id as u16), Some(sym.clone()));
    assert_eq!(c.symbol_by_market(sber.market, "SBER"), Some(sym));
    assert!(c.symbol_by_board("TQBR", "NOPE").is_none());
    assert!(c.symbol_by_sec_id(u16::MAX).is_none());
    let stats = c.stats();
    assert!(stats.polls >= 1 && stats.unknown_records == 0, "{stats:?}");
    assert!(srv.errors().is_empty(), "{:?}", srv.errors());
    c.close().await.unwrap();
}

#[tokio::test]
async fn dial_loads_snapshot_tail_accounts() {
    // The E07 end-of-load tail: one client, one money position, the overnight flag.
    let mut srv = new_startup_server();
    srv.snapshot = common::fixture("testdata/snapshot-tail-live.hex");
    let srv = Arc::new(srv);
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut cfg = config(&srv);
    {
        let events = Arc::clone(&events);
        cfg.on_load_event = Some(Arc::new(move |evs: &[Event]| {
            events.lock().unwrap().extend_from_slice(evs);
        }));
    }
    let c = Client::dial(cfg).await.unwrap();
    let accounts = c.accounts();
    assert_eq!(accounts.len(), 1, "{accounts:?}");
    assert_eq!(accounts[0].id, "TESTCLIEN");
    assert_eq!(c.money_positions().len(), 1);
    assert!(!c.overnight().status);
    assert!(c.sec_positions().is_empty());
    assert!(c.unions().is_empty());
    {
        let got = events.lock().unwrap();
        assert!(
            got.iter()
                .any(|e| matches!(e, Event::ClientAccount(a) if a.id == "TESTCLIEN"))
        );
        assert!(got.iter().any(|e| matches!(e, Event::MoneyPosition(_))));
    }
    c.close().await.unwrap();
}

#[tokio::test]
async fn logout_sends_rq_logout_and_closes() {
    let srv = Arc::new(new_startup_server());
    let c = dial(&srv).await;
    c.logout().await.unwrap();
    // The close is final: later calls fail with the closed error, close stays idempotent.
    let err = c.server_time_difference().await.unwrap_err();
    assert!(matches!(err, Error::Closed), "{err:?}");
    c.close().await.unwrap();
    // The server may see RQ_LOGOUT slightly after the client closed.
    for _ in 0..200 {
        if srv.logouts() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(srv.logouts(), 1);
    assert!(srv.requests().iter().any(|r| r.typ == RQ_LOGOUT));
}

#[test]
fn client_config_debug_redacts_credentials() {
    let cfg = ClientConfig::new("testserver:0", TEST_LOGIN, TEST_PASSWORD);
    let text = format!("{cfg:?}");
    assert!(!text.contains(TEST_PASSWORD), "{text}");
    assert!(!text.contains(TEST_LOGIN), "{text}");
    assert!(text.contains("login: \"***\""), "{text}");
    assert!(text.contains("password: \"***\""), "{text}");
}
