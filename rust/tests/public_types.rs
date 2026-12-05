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
