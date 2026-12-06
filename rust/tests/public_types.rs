//! Compile-time proof that the types in the public signatures can be named downstream.

use txmlconnector_native::{
    Client, ClientConfig, ClientInfo, HistoryRequest, Info, OnDictionaries, OnLoadEvent, OnLogin,
    OnSecurities, Polled, RunOptions, Stats, Subscription, TickRequest, TimeDiff, VersionInfo,
};

#[test]
fn login_types_are_nameable() {
    let _: fn(&Client) -> Info = Client::info;
    let _: Option<VersionInfo> = Info::default().version().cloned();
    let mut cfg = ClientConfig::default();
    cfg.client = ClientInfo::default();
    let on_login: OnLogin = std::sync::Arc::new(|info: &Info, _, _| {
        let _ = info.sid();
    });
    cfg.on_login = Some(on_login);
    let _: (
        Option<OnDictionaries>,
        Option<OnLoadEvent>,
        Option<OnSecurities>,
    ) = (None, None, None);
    let _ = (Stats::default(), TimeDiff::default());
    let _ = (RunOptions::default(), Subscription::default());
    let _: Option<Polled> = None;
    let _ = HistoryRequest::new(Default::default(), 1, 1);
    let _ = TickRequest::new(Default::default(), 0);
}

fn assert_send_sync<T: Send + Sync>() {}
fn assert_send<T: Send>(_: &T) {}
fn assert_future<T: std::future::Future>(_: &T) {}

/// Final review M12: the client and the error cross tasks and threads, and the futures of the
/// key methods can be spawned on a multi-threaded runtime. Compile-time only: the futures are
/// built and dropped, never polled.
#[test]
fn client_error_and_futures_are_send() {
    use std::future::IntoFuture;
    use txmlconnector_native::Error;
    use txmlconnector_native::model::{LocalTransactionId, NewOrder};
    assert_send_sync::<Client>();
    assert_send_sync::<Error>();
    assert_send_sync::<ClientConfig>();
    assert_send_sync::<LocalTransactionId>();
    fn futures(c: &Client) {
        assert_send(&c.poll());
        assert_send(&c.poll_partial());
        assert_send(&c.run(RunOptions::default(), |_| Ok(())));
        assert_send(&c.new_order(NewOrder::default()));
        assert_future(&c.new_order(NewOrder::default()));
        assert_send(&c.new_order(NewOrder::default()).into_future());
        assert_send(&c.reconnect());
        assert_send(&c.history(HistoryRequest::new(Default::default(), 1, 1)));
        assert_send(&c.close());
        assert_send(&Client::dial(ClientConfig::default()));
    }
    let _ = futures;
}
