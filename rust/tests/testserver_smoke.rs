//! Smoke test of the fake server through the public surface only.

mod common;

use std::time::Duration;

use tokio::io::AsyncReadExt;

#[tokio::test]
async fn dial_and_drop() {
    let srv = common::new_run_server();
    assert!(!srv.startup.is_empty() && !srv.snapshot.is_empty());
    let dial = srv.dialer();
    let mut stream = dial("demo:3939".to_owned()).await.unwrap();

    srv.drop_connections();
    let mut buf = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
        .await
        .expect("read after drop must not hang")
        .unwrap();
    assert_eq!(n, 0, "server side closed");
    assert!(srv.requests().is_empty());
    assert_eq!(srv.logouts(), 0);
    assert!(srv.errors().is_empty(), "{:?}", srv.errors());
    assert_eq!(common::TEST_LOGIN, "TESTLOGIN");
    assert!(!common::TEST_PASSWORD.is_empty());
}
