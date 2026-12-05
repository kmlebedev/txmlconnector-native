//! Live smoke test against the TRANSAQ demo server.
//!
//! Ignored by default. Run it on a trading day (09:50-23:50 MSK, weekdays):
//!
//! ```text
//! set -a; . ~/re/demo.env; set +a
//! cargo test --all-features --test live -- --ignored
//! ```
//!
//! Reads `TC_LOGIN`, `TC_PASSWORD` and the optional `TC_ADDRESS` from the environment and never
//! prints their values. It sends no trading operation: login, subscribe, run, logout.

use std::time::Duration;

use txmlconnector_native::model::{Event, Symbol};
use txmlconnector_native::{Client, ClientConfig, Error, RunOptions, Subscription};

const DEFAULT_ADDRESS: &str = "tr1-demo5.finam.ru:3939";
const WAIT: Duration = Duration::from_secs(60);

/// Stops `run` once the first non-empty batch has arrived.
#[derive(Debug)]
struct Done;

impl std::fmt::Display for Done {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("first batch received")
    }
}

impl std::error::Error for Done {}

#[tokio::test]
#[ignore = "needs TC_LOGIN/TC_PASSWORD and a live demo server"]
async fn live_login_and_trades() {
    let (Ok(login), Ok(password)) = (std::env::var("TC_LOGIN"), std::env::var("TC_PASSWORD"))
    else {
        panic!("TC_LOGIN and TC_PASSWORD must be set");
    };
    let mut cfg = ClientConfig::default();
    cfg.address = std::env::var("TC_ADDRESS").unwrap_or_else(|_| DEFAULT_ADDRESS.to_owned());
    cfg.login = login;
    cfg.password = password;

    let client = Client::dial(cfg).await.expect("dial");

    let sber = Symbol::new("TQBR", "SBER");
    let mut sub = Subscription::new();
    sub.all_trades = vec![sber.clone()];
    sub.quotations = vec![sber];
    client.subscribe(&sub).await.expect("subscribe");

    let mut events = 0usize;
    let mut trades = 0usize;
    let run = tokio::time::timeout(
        WAIT,
        client.run(
            RunOptions::with_rq_delay(Duration::from_millis(100)),
            |batch| {
                if batch.is_empty() {
                    return Ok(());
                }
                events += batch.len();
                trades += batch
                    .iter()
                    .filter(|e| matches!(e, Event::Trade(_)))
                    .count();
                Err(Box::new(Done))
            },
        ),
    )
    .await;
    match run {
        // The handler stopped the loop after the first batch.
        Ok(Err(Error::Handler(e))) if e.downcast_ref::<Done>().is_some() => {}
        Ok(other) => panic!("run ended unexpectedly: {other:?}"),
        // No data within WAIT (a quiet market) is not a failure of the session.
        Err(_) => eprintln!("no batch within {WAIT:?}"),
    }
    eprintln!("events: {events}, trades: {trades}");

    client.logout().await.expect("logout");
}
