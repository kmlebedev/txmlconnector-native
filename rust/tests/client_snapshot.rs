//! Tests of the snapshot load gate: waiting for the 0x05 state record ("Snapshot accepted"),
//! `ClientConfig::snapshot_timeout` and the tail drain (port of `native/client_snapshot_test.go`).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use txmlconnector_native::testserver::{REPLY_FLAGS, Server};
use txmlconnector_native::{Client, ClientConfig, Error};

use common::{TEST_LOGIN, TEST_PASSWORD, client_snapshot, fixture};

const RQ_MAIN: u8 = 5;
/// The end-of-load state record (Go `records.TagState`).
const TAG_STATE: u8 = 0x05;
/// Go `snapshotTailMaxPolls`.
const SNAPSHOT_TAIL_MAX_POLLS: usize = 32;
const TIMEOUT: Duration = Duration::from_secs(10);

/// A server with the demo dictionaries and the synthetic client snapshot that keeps the state
/// record out of the first RQ_MAIN reply.
fn snapshot_server() -> Server {
    let mut srv = Server::new();
    srv.startup = fixture("records/testdata/startup-demo.hex");
    srv.snapshot = client_snapshot();
    srv.no_snapshot_state = true;
    srv
}

fn config(srv: &Arc<Server>) -> ClientConfig {
    let mut cfg = ClientConfig::default();
    cfg.address = "testserver:0".into();
    cfg.login = TEST_LOGIN.into();
    cfg.password = TEST_PASSWORD.into();
    cfg.dial = Some(srv.dialer());
    cfg.rq_delay = Duration::from_millis(10);
    cfg
}

async fn dial(cfg: ClientConfig) -> Result<Client, Error> {
    tokio::time::timeout(TIMEOUT, Client::dial(cfg))
        .await
        .expect("dial did not finish")
}

/// Go `TestDialWaitsForSnapshotAccepted`: a short reply is not the end of the snapshot, the
/// load keeps polling until 0x05 arrives.
#[tokio::test]
async fn dial_waits_for_snapshot_accepted() {
    let srv = Arc::new(snapshot_server());
    {
        let srv = Arc::clone(&srv);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            srv.queue_main(vec![TAG_STATE]);
        });
    }
    let start = Instant::now();
    let c = dial(config(&srv)).await.expect("dial");
    assert!(
        start.elapsed() >= Duration::from_millis(60),
        "dial returned after {:?}, before the snapshot state record arrived",
        start.elapsed()
    );
    assert_eq!(srv.pending_main(), 0, "state record was not consumed");
    c.close().await.expect("close");
}

/// Go `TestDialSnapshotTimeout`: `snapshot_timeout` bounds the wait when 0x05 never comes.
#[tokio::test]
async fn dial_snapshot_timeout() {
    let srv = Arc::new(snapshot_server());
    let mut cfg = config(&srv);
    cfg.snapshot_timeout = Duration::from_millis(50);
    let start = Instant::now();
    let err = dial(cfg).await.expect_err("dial must fail");
    assert!(matches!(err, Error::SnapshotTimeout), "err = {err:?}");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "dial took {:?} with snapshot_timeout=50ms",
        start.elapsed()
    );
}

/// Go `TestDialDrainsSnapshotTailAfterAccepted`: after the marker the load drains short tail
/// replies with records, stopping only on an empty reply.
#[tokio::test]
async fn dial_drains_snapshot_tail_after_accepted() {
    let srv = Arc::new(snapshot_server());
    let snapshot = client_snapshot();
    let mut marker = vec![TAG_STATE];
    marker.extend_from_slice(&snapshot);
    let replies = [snapshot.clone(), marker, snapshot, Vec::new()];
    let calls = Arc::new(AtomicUsize::new(0));
    {
        let calls = Arc::clone(&calls);
        srv.handle(RQ_MAIN, move |_| {
            let i = calls.fetch_add(1, Ordering::SeqCst);
            (REPLY_FLAGS, replies.get(i).cloned().unwrap_or_default())
        });
    }
    let load_events = Arc::new(AtomicUsize::new(0));
    let mut cfg = config(&srv);
    cfg.snapshot_timeout = Duration::from_secs(1);
    {
        let load_events = Arc::clone(&load_events);
        cfg.on_load_event = Some(Arc::new(move |events| {
            load_events.fetch_add(events.len(), Ordering::SeqCst);
        }));
    }
    let c = dial(cfg).await.expect("dial");
    let polls = calls.load(Ordering::SeqCst);
    assert!(
        polls >= 4,
        "RQ_MAIN polls during load = {polls}, want at least 4"
    );
    let events = load_events.load(Ordering::SeqCst);
    assert!(
        events >= 3,
        "load events from tail chunks = {events}, want at least 3"
    );
    c.close().await.expect("close");
}

/// Go `TestDialSnapshotTailIsBounded`: a tail that never yields an empty reply does not hold
/// the load until `snapshot_timeout`.
#[tokio::test]
async fn dial_snapshot_tail_is_bounded() {
    let srv = Arc::new(snapshot_server());
    let mut marker = vec![TAG_STATE];
    marker.extend_from_slice(&client_snapshot());
    let calls = Arc::new(AtomicUsize::new(0));
    {
        let calls = Arc::clone(&calls);
        srv.handle(RQ_MAIN, move |_| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                (REPLY_FLAGS, marker.clone())
            } else {
                // A short reply that is never empty: one more state record.
                (REPLY_FLAGS, vec![TAG_STATE])
            }
        });
    }
    let mut cfg = config(&srv);
    cfg.rq_delay = Duration::from_millis(1);
    cfg.snapshot_timeout = Duration::from_secs(3);
    let c = dial(cfg).await.expect("dial");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1 + SNAPSHOT_TAIL_MAX_POLLS,
        "marker reply + bounded tail"
    );
    c.close().await.expect("close");
}
