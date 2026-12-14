//! The typed TRANSAQ client (port of `native/client.go` and its service files).
//!
//! [`Client::dial`] logs in, loads the dictionaries and the initial snapshot and builds the
//! security catalog. This file is the dial/load part; the service methods are in `service`, the
//! end-of-load account store in `accounts`, the `<security>` conversion in `security`.

mod accounts;
mod events;
#[cfg(test)]
mod fuzz_tests;
mod history;
mod localzone;
mod margin;
mod news;
mod options;
mod orders;
mod password;
mod portfolio;
mod positions;
mod recover;
mod rps;
mod secinfo;
mod security;
mod service;
mod stoporders;
mod subscribe;
mod ticks;
mod transaction;

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::model::{
    ClientAccount, Event, LocalTransactionId, MarginTemplate, MoneyPosition, Overnight,
    SecPosition, SecuritiesAdded, Security, ServerStatus, Startup, Symbol, Timestamp, Trade,
    TransactionId, Union, UnknownRecord,
};
use crate::records::{
    self, Catalog, RecordsError, SecSpec, SharedStartup, parse_margin_template, parse_startup,
    time_zone_name,
};
use crate::session::{
    ClientInfo, Config, Conn, ConnHandle, DEFAULT_REQUEST_TIMEOUT, Info, RQ_LOGOUT, spawn,
};
use crate::transport::{AsyncStream, DialFn};
use crate::{Error, Result};

pub use history::HistoryRequest;
pub use service::TimeDiff;
pub use subscribe::Subscription;
pub use ticks::TickRequest;
pub use transaction::PendingTransaction;

pub(crate) use security::security_of;

/// The default RQ_MAIN poll period of `run`.
const DEFAULT_RUN_RQ_DELAY: Duration = Duration::from_millis(100);
/// The smallest RQ_MAIN poll period, as the DLL raises smaller values.
const MIN_RUN_RQ_DELAY: Duration = Duration::from_millis(10);
/// The recovery window when the server gave no value.
const DEFAULT_SESSION_TTL: Duration = Duration::from_secs(120);
const NANOS: i64 = 1_000_000_000;

/// Called once RQ_PWD succeeded, before the load, with the effective request timeout and
/// session window (DLL log: "Logged in").
pub type OnLogin = Arc<dyn Fn(&Info, Duration, Duration) + Send + Sync>;
/// Called once after RQ_STARTUP is parsed, before the first RQ_MAIN poll.
pub type OnDictionaries = Arc<dyn Fn(&Startup) + Send + Sync>;
/// Called after every load poll that carried new R_SEC_NEW records, with exactly those.
pub type OnSecurities = Arc<dyn Fn(&[Security]) + Send + Sync>;
/// Called while the snapshot is loading with the events of one RQ_MAIN reply in wire order.
pub type OnLoadEvent = Arc<dyn Fn(&[Event]) + Send + Sync>;

/// Bound for the initial snapshot load when `ClientConfig::snapshot_timeout` is zero (Go
/// `defaultSnapshotTimeout`).
const DEFAULT_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Bounds the post-acceptance tail drain: once 0x05 is seen, at most this many non-empty
/// RQ_MAIN replies are consumed before the load returns and `run` continues with the stream
/// (Go `snapshotTailMaxPolls`; I, the live production tail is 4).
const SNAPSHOT_TAIL_MAX_POLLS: usize = 32;

/// Bound for the history requests in flight when `ClientConfig::history_concurrency` is zero
/// (Go `defaultHistoryConcurrency`; I, the DLL queueing of mass gethistorydata is not
/// recovered).
const DEFAULT_HISTORY_CONCURRENCY: usize = 4;

/// Configures a typed session (Go `ClientConfig`).
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct ClientConfig {
    /// `host:port` of the server.
    pub address: String,
    /// The login. It is never printed by `Debug`.
    pub login: String,
    /// The password. It is never printed by `Debug`.
    pub password: String,
    /// The host description sent at login; a description of this host when it is zero.
    pub client: ClientInfo,
    /// Bounds each exchange; 20 s when zero. A value not below the session window becomes half
    /// of it.
    pub request_timeout: Duration,
    /// The `<connect>` language: `"ru"` (default) or `"en"`, the trailer byte of RQ_PWD (RE-1:
    /// ru=0, en=1). An unknown value fails [`Client::dial`].
    pub language: String,
    /// XML-layer `<connect>` option (RE-1), stored only.
    pub milliseconds: bool,
    /// XML-layer `<connect>` option (RE-1), stored only.
    pub utc_time: bool,
    /// XML-layer `<connect>` option (RE-1), stored only: its XML effect is not recovered.
    pub auto_pos: bool,
    /// XML-layer `<connect>` option (RE-1), stored only.
    pub micex_registers: bool,
    /// The default RQ_MAIN poll period of `run` when its options do not set one; 100 ms when
    /// zero.
    pub rq_delay: Duration,
    /// Bounds the initial snapshot load: waiting for the end-of-load state record 0x05 (the DLL
    /// "Snapshot accepted" marker), RQ_INQUIRE_UT margin templates and draining the tail replies.
    /// Zero uses 5 minutes; the operation's own timeout also applies.
    pub snapshot_timeout: Duration,
    /// Bounds the [`Client::history`] requests in flight (RQ_HISTORY_EXT sent, candles not yet
    /// collected): calls over the limit wait for a slot before they touch the connection, so a
    /// mass candle load cannot queue its exchanges ahead of the RQ_MAIN polls of `run`. Zero
    /// uses 4; a negative value disables the limit (Go `HistoryConcurrency`).
    pub history_concurrency: i32,
    /// Overrides the recovery window (the RQ_PWD value when zero) with the DLL normalization of
    /// the `<connect>` value: below 20 s it is raised to 20 s, 20..300 s are seconds, and from
    /// 300 s on the number is read as milliseconds (300 s means 300 ms, 120 000 s means 120 s).
    pub session_timeout: Duration,
    /// The client refresh period of the limits request; stored only.
    pub push_u_limits: Duration,
    /// The client refresh period of the positions request; stored only.
    pub push_pos_equity: Duration,
    /// Overrides the offset of the local time from UTC in seconds used by
    /// [`Client::server_time_difference`]; the host zone (Go `time.Local`: `$TZ`,
    /// `/etc/localtime`; UTC on Windows) when `None`.
    pub local_utc_offset_secs: Option<i32>,
    /// Opens the connection; a TCP connection when `None`.
    pub dial: Option<DialFn>,
    /// See [`OnLogin`].
    pub on_login: Option<OnLogin>,
    /// See [`OnDictionaries`].
    pub on_dictionaries: Option<OnDictionaries>,
    /// See [`OnSecurities`]. Unlike Go this gets [`Security`] values: the raw record type is
    /// not public.
    pub on_securities: Option<OnSecurities>,
    /// See [`OnLoadEvent`].
    pub on_load_event: Option<OnLoadEvent>,
}

impl ClientConfig {
    /// A configuration with the server address and the credentials; every other field has its
    /// default (see the field docs). The struct is `#[non_exhaustive]`, so set further options
    /// on the returned value:
    ///
    /// ```
    /// use std::time::Duration;
    /// use txmlconnector_native::ClientConfig;
    ///
    /// let mut cfg = ClientConfig::new("tr1-demo5.finam.ru:3939", "login", "password");
    /// cfg.request_timeout = Duration::from_secs(10);
    /// ```
    pub fn new(
        address: impl Into<String>,
        login: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        Self {
            address: address.into(),
            login: login.into(),
            password: password.into(),
            ..Default::default()
        }
    }
}

impl fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientConfig")
            .field("address", &self.address)
            .field("login", &"***")
            .field("password", &"***")
            .field("client", &self.client)
            .field("request_timeout", &self.request_timeout)
            .field("language", &self.language)
            .field("milliseconds", &self.milliseconds)
            .field("utc_time", &self.utc_time)
            .field("auto_pos", &self.auto_pos)
            .field("micex_registers", &self.micex_registers)
            .field("rq_delay", &self.rq_delay)
            .field("session_timeout", &self.session_timeout)
            .field("snapshot_timeout", &self.snapshot_timeout)
            .field("history_concurrency", &self.history_concurrency)
            .field("push_u_limits", &self.push_u_limits)
            .field("push_pos_equity", &self.push_pos_equity)
            .field("local_utc_offset_secs", &self.local_utc_offset_secs)
            .field("dial", &self.dial.as_ref().map(|_| ".."))
            .field("on_login", &self.on_login.as_ref().map(|_| ".."))
            .field(
                "on_dictionaries",
                &self.on_dictionaries.as_ref().map(|_| ".."),
            )
            .field("on_securities", &self.on_securities.as_ref().map(|_| ".."))
            .field("on_load_event", &self.on_load_event.as_ref().map(|_| ".."))
            .finish()
    }
}

/// What decoding has seen (Go `Stats`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stats {
    /// RQ_MAIN polls.
    pub polls: i64,
    /// Trades delivered.
    pub trades: i64,
    /// Trades dropped as duplicates.
    pub duplicates: i64,
    /// Polls that stopped at a record without a known layout.
    pub unknown_records: i64,
    /// The tag that stopped decoding of a payload.
    pub last_unknown_tag: u8,
}

/// The outcome of [`Client::poll_partial`] (the Go `Poll` triple).
#[derive(Debug)]
#[must_use = "the poll may carry an error"]
#[non_exhaustive]
pub struct Polled {
    /// The events decoded from the reply, in wire order; on an error the ones before it.
    pub events: Vec<Event>,
    /// The reply filled the buffer and the server has queued data.
    pub more: bool,
    /// The failure of the exchange or of decoding the payload.
    pub error: Option<Error>,
}

/// Options of [`Client::run`] (Go `RunOptions`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RunOptions {
    /// The pause between RQ_MAIN poll rounds. Zero means [`ClientConfig::rq_delay`], then
    /// 100 ms; values below 10 ms are raised to 10 ms, as the DLL does.
    pub rq_delay: Duration,
}

impl RunOptions {
    /// Options with the given poll period.
    pub fn with_rq_delay(rq_delay: Duration) -> Self {
        Self { rq_delay }
    }
}

/// The mutable session state (the Go `Client` fields behind `c.mu`).
struct State {
    info: Info,
    catalog: Option<Catalog>,
    /// How many catalog securities the load and the securities-added events of `run` have
    /// covered. It is separate from the catalog's drain cursor.
    sec_reported: usize,
    server_tz: String,
    /// UTC = wall + bias, in nanoseconds.
    bias: i64,
    stats: Stats,
    accounts: accounts::Accounts,
    margin_templates: HashMap<u8, MarginTemplate>,
    /// The login of the session: the author of the stop orders of this client.
    login: String,
    /// The password the next reconnect logs in with: the configured one until a successful
    /// change_pass replaces it.
    password: String,
    /// The subscription mask per stable symbol.
    subs: HashMap<Symbol, u8>,
    /// The RQ_SEC_SPEC cache of the subscribed securities.
    sec_specs: HashMap<u16, SecSpec>,
    /// The pending history requests by series (Go `history`).
    history: HashMap<history::HistoryKey, history::HistoryCollector>,
    /// The last collector token handed out.
    next_history_token: u64,
    /// The state of the event decoders.
    events: events::EventState,
    /// True while `reconnect` replaces the session (Go `recovering`): subscribe fails fast.
    recovering: bool,
    /// A terminal session failure (Go `fatal`, set by a fatal change_pass): `run` stops and no
    /// recovery is attempted until `reconnect`.
    fatal: bool,
    /// Set by [`Client::close`] and [`Client::logout`]: the session task is stopped for good, so
    /// `run` ends with [`Error::ClientClosed`] instead of recovering, and `reconnect` is refused.
    closed: bool,
    /// Set when a failed `reconnect` detached the connection, cleared when a new session is
    /// installed: a short recovery in flight stops instead of redialing.
    detached: bool,
    /// The load snapshot state record (0x05, "Snapshot accepted") was received (Go
    /// `snapshotAccepted`).
    snapshot_accepted: bool,
    /// The last RQ_MAIN reply carried no payload (tail drain end).
    last_poll_empty: bool,
}

struct Inner {
    /// The configuration with the request timeout normalized after RQ_PWD.
    cfg: ClientConfig,
    conn: ConnHandle,
    state: Mutex<State>,
    transaction_outcomes: Mutex<HashMap<LocalTransactionId, Result<TransactionId>>>,
    /// One permit per history request in flight; `None` means no limit.
    history_slots: Option<tokio::sync::Semaphore>,
}

/// A native TRANSAQ session with typed market data. Cloning shares the session.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

fn rec_err(e: RecordsError) -> Error {
    Error::Protocol(e.to_string())
}

fn default_dial() -> DialFn {
    Arc::new(|address: String| {
        Box::pin(async move {
            let stream = tokio::net::TcpStream::connect(address).await?;
            stream.set_nodelay(true)?;
            Ok(Box::new(stream) as Box<dyn AsyncStream>)
        })
    })
}

fn is_zero_client(ci: &ClientInfo) -> bool {
    ci.computer_name.is_empty()
        && ci.user_name.is_empty()
        && ci.os.is_empty()
        && ci.hardware_id == 0
        && ci.addresses.is_empty()
}

/// Go's `GOOS` name of a Rust `std::env::consts::OS` value.
fn go_os(os: &str) -> &str {
    match os {
        "macos" => "darwin",
        other => other,
    }
}

/// Go's `GOARCH` name of a Rust `std::env::consts::ARCH` value; `little` is the target byte
/// order, which Go folds into the name for MIPS and PowerPC 64.
fn go_arch(arch: &str, little: bool) -> String {
    match arch {
        "x86_64" => "amd64".into(),
        "aarch64" => "arm64".into(),
        "x86" => "386".into(),
        "loongarch64" => "loong64".into(),
        "powerpc64" if little => "ppc64le".into(),
        "powerpc64" => "ppc64".into(),
        "mips" if little => "mipsle".into(),
        "mips64" if little => "mips64le".into(),
        other => other.to_owned(),
    }
}

/// The host name like Go's `os.Hostname`: on Linux `/proc/sys/kernel/hostname`, elsewhere (and
/// when that fails) the environment; there is no `gethostname` without a dependency.
fn host_name() -> String {
    #[cfg(target_os = "linux")]
    if let Ok(h) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        let h = h.trim_end_matches('\n');
        if !h.is_empty() {
            return h.to_owned();
        }
    }
    env_first(&["HOSTNAME", "COMPUTERNAME", "HOST"])
}

fn env_first(names: &[&str]) -> String {
    names
        .iter()
        .find_map(|n| std::env::var(n).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default()
}

/// A description of this host (Go `DefaultClientInfo`): host name, user from the environment,
/// the OS as `goos/goarch `.
fn default_client_info() -> ClientInfo {
    ClientInfo {
        computer_name: host_name(),
        user_name: env_first(&["USER", "USERNAME", "LOGNAME"]),
        os: format!(
            "{}/{} ",
            go_os(std::env::consts::OS),
            go_arch(std::env::consts::ARCH, cfg!(target_endian = "little"))
        ),
        ..Default::default()
    }
}

/// Maps the `<connect>` language to the RQ_PWD trailer byte the DLL writes (RE-1: `ru` is 0,
/// `en` is 1).
fn language_trailer(language: &str) -> Result<u8> {
    match language {
        "" | "ru" => Ok(0),
        "en" => Ok(1),
        other => Err(Error::InvalidArgument(format!(
            "unknown language {}",
            crate::model::go_quote(other)
        ))),
    }
}

/// The session lifetime (the recovery window): the `<connect>` override first, otherwise the
/// RQ_PWD value with the DLL normalization (below 0x14 is 20 s, below 300 is seconds, otherwise
/// milliseconds). Go `effectiveSessionTTL`.
pub(crate) fn effective_session_ttl(override_: Duration, info: Option<&Info>) -> Duration {
    if !override_.is_zero() {
        return if override_ < Duration::from_secs(20) {
            // The DLL statcard: below 20 s becomes 20 s (Go also maps negative values there;
            // a std Duration has none).
            Duration::from_secs(20)
        } else if override_ < Duration::from_secs(300) {
            override_
        } else {
            // From 300 on the value is treated as milliseconds.
            Duration::from_millis(override_.as_secs())
        };
    }
    let Some(info) = info else {
        return DEFAULT_SESSION_TTL;
    };
    match info.session_timeout {
        v if v < 0x14 => Duration::from_secs(20),
        v if v < 300 => Duration::from_secs(v as u64),
        v => Duration::from_millis(v as u64),
    }
}

/// Applies the DLL request_timeout rules: 20 s by default, and a value not below the session
/// window becomes half of it. Go `normalizeRequestTimeout`.
pub(crate) fn normalize_request_timeout(request: Duration, session_ttl: Duration) -> Duration {
    let request = if request.is_zero() {
        DEFAULT_REQUEST_TIMEOUT
    } else {
        request
    };
    if !session_ttl.is_zero() && request >= session_ttl {
        session_ttl / 2
    } else {
        request
    }
}

impl Client {
    /// Logs in, loads the dictionaries and the initial snapshot (RQ_TIME, RQ_STARTUP, RQ_MAIN
    /// until drained), builds the security catalog and requests the margin templates. Dropping
    /// the future abandons the dial and closes the connection.
    pub async fn dial(mut cfg: ClientConfig) -> Result<Client> {
        let dial = cfg.dial.clone().unwrap_or_else(default_dial);
        if is_zero_client(&cfg.client) {
            cfg.client = default_client_info();
        }
        if !cfg.language.is_empty() {
            cfg.client.trailer = language_trailer(&cfg.language)?;
        }
        let stream = dial(cfg.address.clone()).await?;
        let login = Config {
            login: cfg.login.clone(),
            password: cfg.password.clone(),
            client: cfg.client.clone(),
            request_timeout: cfg.request_timeout,
        };
        // A failed login drops (closes) the stream.
        let (mut conn, info) = Conn::login(stream, &login).await?;
        // The DLL normalizes request_timeout against session_timeout once RQ_PWD brought the
        // server value: the default is 20 s, and a value >= the window becomes half the window
        // (docs/protocol/connect.md).
        let session_ttl = effective_session_ttl(cfg.session_timeout, Some(&info));
        cfg.request_timeout = normalize_request_timeout(cfg.request_timeout, session_ttl);
        conn.set_request_timeout(cfg.request_timeout);
        if let Some(on_login) = &cfg.on_login {
            on_login(&info, cfg.request_timeout, session_ttl);
        }
        let login_name = cfg.login.clone();
        let password = cfg.password.clone();
        let history_slots = match cfg.history_concurrency {
            n if n < 0 => None,
            0 => Some(tokio::sync::Semaphore::new(DEFAULT_HISTORY_CONCURRENCY)),
            n => Some(tokio::sync::Semaphore::new(n.unsigned_abs() as usize)),
        };
        let client = Client {
            inner: Arc::new(Inner {
                cfg,
                conn: spawn(conn),
                state: Mutex::new(State {
                    info,
                    catalog: None,
                    sec_reported: 0,
                    server_tz: String::new(),
                    bias: 0,
                    stats: Stats::default(),
                    accounts: accounts::Accounts::default(),
                    margin_templates: HashMap::new(),
                    login: login_name,
                    password,
                    subs: HashMap::new(),
                    sec_specs: HashMap::new(),
                    history: HashMap::new(),
                    next_history_token: 0,
                    events: events::EventState::default(),
                    recovering: false,
                    fatal: false,
                    closed: false,
                    detached: false,
                    snapshot_accepted: false,
                    last_poll_empty: false,
                }),
                transaction_outcomes: Mutex::new(HashMap::new()),
                history_slots,
            }),
        };
        if let Err(e) = client.load().await {
            client.inner.conn.close().await;
            return Err(e);
        }
        Ok(client)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // A callback that panicked must not make the whole client unusable.
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Requests the margin template of every union category once the snapshot is accepted
    /// (0x05), as the DLL does once R_UNION arrives (S: one RQ_INQUIRE_UT for category 18 on production; none on the
    /// demo, which has no union). A failure leaves the permissions on the template-less path,
    /// like a missing template in the DLL.
    async fn load_margin_templates(&self) {
        let cats = self.lock().accounts.union_category_list();
        for cat in cats {
            let Ok(doc) = self.inner.conn.inquire_ut(cat).await else {
                continue;
            };
            let Ok(template) = parse_margin_template(&doc) else {
                continue;
            };
            self.lock().margin_templates.insert(cat, template);
        }
    }

    /// Consumes the RQ_STARTUP dictionaries and the initial RQ_MAIN snapshot: polls until the
    /// 0x05 R_STATE ("Snapshot accepted") record arrives, requests the margin templates, then
    /// drains the tail replies until an empty RQ_MAIN reply (at most
    /// `SNAPSHOT_TAIL_MAX_POLLS`), all within [`ClientConfig::snapshot_timeout`]. The events of
    /// each poll are handed to [`ClientConfig::on_load_event`] in wire order; unknown layouts are
    /// counted in [`Stats`], not reported.
    async fn load(&self) -> Result<()> {
        let conn = &self.inner.conn;
        let st = conn.time().await?;
        // Bytes 0..1 of the zone block hold the bias in minutes (-180 for MSK), with Windows
        // sign: UTC = local + bias.
        let minutes = i16::from_le_bytes([st.zone[0], st.zone[1]]);
        {
            let mut s = self.lock();
            s.bias = i64::from(minutes) * 60 * NANOS;
            s.server_tz = time_zone_name(st.zone).unwrap_or("").to_owned();
        }
        let payload = conn.startup().await?;
        let startup: SharedStartup = Arc::new(parse_startup(&payload).map_err(rec_err)?);
        {
            let mut s = self.lock();
            s.catalog = Some(Catalog::new(Arc::clone(&startup)));
            s.snapshot_accepted = false;
        }
        if let Some(f) = &self.inner.cfg.on_dictionaries {
            f(&startup);
        }
        let timeout = if self.inner.cfg.snapshot_timeout.is_zero() {
            DEFAULT_SNAPSHOT_TIMEOUT
        } else {
            self.inner.cfg.snapshot_timeout
        };
        let wait = async {
            let delay = self.run_rq_delay(Duration::ZERO);
            let mut templates_sent = false;
            let mut tail_polls = 0usize;
            loop {
                let (events, more) = self.poll().await?;
                if let Some(f) = &self.inner.cfg.on_securities {
                    let secs = self.drain_pending_securities();
                    if !secs.is_empty() {
                        f(&secs);
                    }
                }
                if let Some(f) = &self.inner.cfg.on_load_event
                    && !events.is_empty()
                {
                    f(&events);
                }
                let (accepted, empty) = {
                    let s = self.lock();
                    (s.snapshot_accepted, s.last_poll_empty)
                };
                if accepted && !templates_sent {
                    templates_sent = true;
                    self.load_margin_templates().await;
                    continue;
                }
                if accepted && empty {
                    break;
                }
                if accepted {
                    tail_polls += 1;
                    if tail_polls >= SNAPSHOT_TAIL_MAX_POLLS {
                        break;
                    }
                }
                if !more {
                    tokio::time::sleep(delay).await;
                }
            }
            Ok::<(), Error>(())
        };
        tokio::time::timeout(timeout, wait)
            .await
            .map_err(|_| Error::SnapshotTimeout)??;
        let mut s = self.lock();
        s.sec_reported = s.catalog.as_ref().map_or(0, Catalog::len);
        Ok(())
    }

    /// The securities the catalog got since the last call, converted.
    fn drain_pending_securities(&self) -> Vec<Security> {
        let mut s = self.lock();
        let Some(cat) = s.catalog.as_mut() else {
            return Vec::new();
        };
        let pending = cat.drain_pending();
        let startup = Arc::clone(cat.startup());
        pending
            .iter()
            .map(|sec| security_of(&startup, sec))
            .collect()
    }

    /// Sends one RQ_MAIN and returns the events of that reply in wire order; `more` reports
    /// that the reply filled the buffer and the server has queued data. A record with an
    /// unimplemented layout ends decoding of that payload: it is counted in [`Stats`] and
    /// reported as one [`UnknownRecord`] whose payload is the remaining tail (the rest of the
    /// payload cannot be split without the layout).
    ///
    /// Go's `Poll` returns the events decoded before a failure together with the error. A Rust
    /// `Result` cannot carry both, so this method returns the error alone and drops those
    /// events; [`Client::poll_partial`] keeps them (it is the same poll). The state of the
    /// client (counters, catalog, order store) is updated either way, as in Go.
    pub async fn poll(&self) -> Result<(Vec<Event>, bool)> {
        let polled = self.poll_partial().await;
        match polled.error {
            Some(e) => Err(e),
            None => Ok((polled.events, polled.more)),
        }
    }

    /// The same poll as [`Client::poll`], with the Go signature semantics: `events` holds what
    /// was decoded before `error`, and `more` is the reply flag even when decoding failed.
    #[must_use = "the poll may carry an error"]
    pub async fn poll_partial(&self) -> Polled {
        let reply = match self.inner.conn.main().await {
            Ok(r) => r,
            Err(e) => {
                return Polled {
                    events: Vec::new(),
                    more: false,
                    error: Some(e),
                };
            }
        };
        let (events, error) = self.lock().decode_reply(&reply.payload);
        Polled {
            events,
            more: reply.more,
            error,
        }
    }

    /// The securities the poll added to the catalog since the load or the previous call, in
    /// R_SEC_NEW order (Go `securitiesAdded`). It tracks its own cursor, separate from the
    /// catalog's drain cursor that belongs to the connector.
    fn securities_added(&self) -> Option<SecuritiesAdded> {
        let mut s = self.lock();
        let cat = s.catalog.as_ref()?;
        let n = cat.len();
        if n <= s.sec_reported {
            return None;
        }
        let startup = Arc::clone(cat.startup());
        let items: Vec<Security> = cat
            .since(s.sec_reported as isize)
            .iter()
            .map(|sec| security_of(&startup, sec))
            .collect();
        s.sec_reported = n;
        Some(SecuritiesAdded { items })
    }

    /// Polls RQ_MAIN and hands every reply's events to `handler` in wire order until a
    /// non-transport error, an unrecovered link loss or a handler error (returned as
    /// [`Error::Handler`]). Dropping the future stops the loop; an exchange in flight is not
    /// cancelled (the session task finishes it), so the next call sees a consistent connection.
    ///
    /// The handler is called exactly once per RQ_MAIN reply, including replies without events
    /// (for example one that carried only catalog mutations): it then gets an empty `Vec`, as
    /// in Go's `Run`. The handler runs on the
    /// polling task, so it must not block for long, and it may call `Client` methods (no lock
    /// is held). An unknown record ends a batch: its [`UnknownRecord`] is the last event of
    /// that batch and polling continues with the next RQ_MAIN. A [`SecuritiesAdded`] for the
    /// R_SEC_NEW records of the reply is the first event of its batch, as the DLL emits
    /// `<securities>` first.
    ///
    /// A transport error (EOF, a closed or failed link, BYE, a timeout) starts the DLL short
    /// recovery and is reported as [`ServerStatus`] events, in the DLL order of the
    /// `server_status` callbacks: `recover = true` right on the loss, then a plain
    /// `connected = true` once the session is restored (polling goes on), or `connected =
    /// false` with `err` when session_timeout expired or the server refused the recovery; `run`
    /// then returns that [`Error::RecoveryTimeout`] and [`Client::reconnect`] starts a new
    /// session. Dropping the future during a recovery stops it after the attempt in flight.
    pub async fn run<F>(&self, opts: RunOptions, mut handler: F) -> Result<()>
    where
        F: FnMut(Vec<Event>) -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>
            + Send,
    {
        let delay = self.run_rq_delay(opts.rq_delay);
        loop {
            tokio::time::sleep(delay).await;
            if let Some(e) = self.terminal_error() {
                return Err(e);
            }
            loop {
                let polled = self.poll().await;
                if let Some(e) = self.terminal_error() {
                    return Err(e);
                }
                let (mut events, more) = match polled {
                    Ok(p) => p,
                    Err(err) => {
                        if !recover::is_transport_error(&err) {
                            return Err(err);
                        }
                        // The DLL reports recover="true" right on the loss, before the
                        // reconnect attempts.
                        handler(vec![Event::ServerStatus(ServerStatus {
                            connected: true,
                            recover: true,
                            err: String::new(),
                        })])
                        .map_err(Error::Handler)?;
                        if let Err(rerr) = self.recover().await {
                            // A close during the recovery ends it without a status: the
                            // session was stopped on purpose, not lost.
                            if self.is_closed() {
                                return Err(Error::ClientClosed);
                            }
                            // DLL: "Request timeout." -> connected="false".
                            handler(vec![Event::ServerStatus(ServerStatus {
                                connected: false,
                                recover: false,
                                err: rerr.to_string(),
                            })])
                            .map_err(Error::Handler)?;
                            return Err(rerr);
                        }
                        // DLL: a plain connected="true" after "Recover succeeded.".
                        handler(vec![Event::ServerStatus(ServerStatus {
                            connected: true,
                            recover: false,
                            err: String::new(),
                        })])
                        .map_err(Error::Handler)?;
                        break;
                    }
                };
                if let Some(added) = self.securities_added() {
                    events.insert(0, Event::SecuritiesAdded(added));
                }
                handler(events).map_err(Error::Handler)?;
                if !more {
                    break;
                }
            }
        }
    }

    /// What ends `run` without a recovery attempt: a closed client first, then the fatal
    /// change_pass failure.
    fn terminal_error(&self) -> Option<Error> {
        if self.is_closed() {
            return Some(Error::ClientClosed);
        }
        self.fatal_error()
    }

    /// Reports whether [`Client::close`] or [`Client::logout`] stopped the session.
    pub(crate) fn is_closed(&self) -> bool {
        self.lock().closed
    }

    /// The terminal session failure (Go `fatalError`): currently only the fatal change_pass
    /// reply makes the connection unusable.
    pub(crate) fn fatal_error(&self) -> Option<Error> {
        self.lock().fatal.then_some(Error::ChangePasswordFatal)
    }

    /// Resets the terminal failure on an explicit reconnect (Go `clearFatal`).
    pub(crate) fn clear_fatal(&self) {
        self.lock().fatal = false;
    }

    /// Records the terminal failure (Go `markFatal`); set before the socket is closed, so a
    /// concurrent `run` that sees the closed link also sees the failure and does not recover.
    pub(crate) fn mark_fatal(&self) {
        self.lock().fatal = true;
    }

    /// The RQ_PWD reply of the current session.
    pub fn info(&self) -> Info {
        self.lock().info.clone()
    }

    /// The Windows name of the server time zone, empty for an unknown block.
    pub fn server_tz(&self) -> String {
        self.lock().server_tz.clone()
    }

    /// A snapshot of the counters.
    pub fn stats(&self) -> Stats {
        self.lock().stats
    }

    /// The security catalog in R_SEC_NEW arrival order (Go `Catalog()`, as typed values).
    pub fn securities(&self) -> Vec<Security> {
        let s = self.lock();
        let Some(cat) = s.catalog.as_ref() else {
            return Vec::new();
        };
        let startup = cat.startup();
        cat.list()
            .iter()
            .map(|sec| security_of(startup, sec))
            .collect()
    }

    /// Resolves the `<security>` form of gethistorydata (board code plus seccode) through the
    /// local catalog.
    pub fn symbol_by_board(&self, board: &str, sec_code: &str) -> Option<Symbol> {
        let s = self.lock();
        s.catalog.as_ref()?.lookup(board, sec_code)?;
        Some(Symbol::new(board, sec_code))
    }

    /// Resolves the `<security>` form of get_securities_info: the DLL looks the security up by
    /// market id and code in the local catalog.
    pub fn symbol_by_market(&self, market: i64, sec_code: &str) -> Option<Symbol> {
        let s = self.lock();
        let cat = s.catalog.as_ref()?;
        let sec = cat
            .list()
            .into_iter()
            .find(|sec| i64::from(sec.market) == market && sec.sec_code == sec_code)?;
        let pit = sec.default_pit()?;
        let board = cat.board(pit.board)?;
        Some(Symbol::new(board.code.clone(), sec.sec_code))
    }

    /// Resolves the `<secid>` form of get_securities_info.
    pub fn symbol_by_sec_id(&self, sec_id: u16) -> Option<Symbol> {
        let s = self.lock();
        let cat = s.catalog.as_ref()?;
        let sec = cat.security(sec_id)?;
        let pit = sec.default_pit()?;
        let board = cat.board(pit.board)?;
        Some(Symbol::new(board.code.clone(), sec.sec_code.clone()))
    }

    /// Renders the trade time as the server (and the DLL) shows it: the UTC instant shifted back
    /// by the server time-zone bias.
    pub fn wall_time(&self, t: &Trade) -> Timestamp {
        let off = -self.lock().bias;
        let nanos = i64::from(t.time.subsec_nanos()) + off.rem_euclid(NANOS);
        Timestamp::from_unix_secs_offset(
            t.time.unix_seconds().saturating_add(off.div_euclid(NANOS)),
            nanos,
        )
    }

    /// The client accounts of the session in arrival order.
    pub fn accounts(&self) -> Vec<ClientAccount> {
        self.lock().accounts.accounts()
    }

    /// The money positions of the session in arrival order.
    pub fn money_positions(&self) -> Vec<MoneyPosition> {
        self.lock().accounts.money_positions()
    }

    /// The paper positions in the order they arrived.
    pub fn sec_positions(&self) -> Vec<SecPosition> {
        self.lock().accounts.sec_positions()
    }

    /// The current R_OVERNIGHT flag (default false).
    pub fn overnight(&self) -> Overnight {
        self.lock().accounts.overnight()
    }

    /// The `<union>` records seen in the session.
    pub fn unions(&self) -> Vec<Union> {
        self.lock().accounts.unions()
    }

    /// The effective request timeout after the normalization against the session window.
    pub fn request_timeout(&self) -> Duration {
        self.inner.cfg.request_timeout
    }

    /// The recovery window: the configured override or the server value, normalized (Go
    /// `sessionTimeout`).
    pub fn session_timeout(&self) -> Duration {
        let info = self.lock().info.clone();
        effective_session_ttl(self.inner.cfg.session_timeout, Some(&info))
    }

    /// The RQ_MAIN poll period: the given one first, then [`ClientConfig::rq_delay`], then
    /// 100 ms; below 10 ms it is raised to 10 ms (Go `runRqDelay`).
    pub(crate) fn run_rq_delay(&self, requested: Duration) -> Duration {
        let mut delay = requested;
        if delay.is_zero() {
            delay = self.inner.cfg.rq_delay;
        }
        if delay.is_zero() {
            delay = DEFAULT_RUN_RQ_DELAY;
        }
        delay.max(MIN_RUN_RQ_DELAY)
    }

    /// Sends RQ_LOGOUT and closes the connection. The DLL does not wait for a reply (FUN_18038d720)
    /// and the demo server sends none. Like [`Client::close`] it ends a running [`Client::run`]
    /// with [`Error::ClientClosed`].
    pub async fn logout(&self) -> Result<()> {
        // Marked before the socket closes, so a concurrent `run` that sees the closed link
        // also sees the close and does not recover.
        self.lock().closed = true;
        let sent = self.inner.conn.send_only(RQ_LOGOUT, Vec::new()).await;
        self.inner.conn.close().await;
        sent
    }

    /// Closes the connection and stops the session task; later requests fail with
    /// [`Error::Closed`], a running [`Client::run`] returns [`Error::ClientClosed`] without a
    /// recovery attempt (after the exchange in flight, at most one short-recovery attempt), and
    /// [`Client::reconnect`] is refused with [`Error::ClientClosed`]. Closing twice is fine.
    pub async fn close(&self) -> Result<()> {
        {
            let mut s = self.lock();
            // Marked before the socket closes (see `logout`).
            s.closed = true;
            // A history collection still waiting for its RQ_MAIN parts can never complete
            // after the close: wake it instead of leaving it to its caller.
            s.fail_history_parts(|| Error::ClientClosed);
        }
        self.inner.conn.close().await;
        Ok(())
    }
}

impl State {
    /// Splits and decodes one RQ_MAIN payload (the body of Go `Poll` under the client lock).
    /// The events decoded before a failure are returned with it, unbatched, as in Go.
    fn decode_reply(&mut self, payload: &[u8]) -> (Vec<Event>, Option<Error>) {
        let (recs, split_err) = records::records(payload);
        self.stats.polls += 1;
        self.last_poll_empty = payload.is_empty();
        let mut unknown = None;
        match split_err {
            None => {}
            Some(RecordsError::Unknown {
                tag,
                offset,
                detail,
            }) => {
                self.stats.unknown_records += 1;
                if detail.is_empty() {
                    self.stats.last_unknown_tag = tag;
                    unknown = Some((tag, offset));
                }
            }
            Some(e) => return (Vec::new(), Some(rec_err(e))),
        }
        let mut events = Vec::new();
        for rec in &recs {
            if rec.tag == crate::records::TAG_STATE {
                self.snapshot_accepted = true;
            }
            if let Some(cat) = self.catalog.as_mut()
                && let Err(e) = cat.apply_mutations(rec)
            {
                return (events, Some(rec_err(e)));
            }
            match self.decode(rec) {
                Ok(evs) => events.extend(evs),
                Err(e) => return (events, Some(e)),
            }
        }
        // The DLL batches the R_MSG records of one reply before the unknown tail is appended.
        let mut events = events::batch_messages(events);
        if let Some((tag, offset)) = unknown {
            events.push(Event::UnknownRecord(UnknownRecord {
                tag,
                offset: offset as i64,
                payload: payload[offset..].to_vec(),
            }));
        }
        (events, None)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::records::{TAG_CLIENT_ASSET, TAG_CLIENT_NEW, TAG_OVERNIGHT, TAG_UNION};
    use crate::testserver::{LOGIN, PASSWORD, Server};
    use crate::testutil::fixture;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// The DLL normalization of session_timeout (FUN_1803895c0): 0 means "use the server
    /// value"; below 20 s becomes 20 s; 20..299 s are seconds; 300 and above are milliseconds.
    #[test]
    fn session_timeout_normalization() {
        for (name, over, want) in [
            ("below 20s", secs(5), secs(20)),
            ("seconds", secs(30), secs(30)),
            ("milliseconds", secs(300), Duration::from_millis(300)),
            ("more milliseconds", secs(1000), secs(1)),
        ] {
            assert_eq!(effective_session_ttl(over, None), want, "{name}");
        }
        assert_eq!(effective_session_ttl(Duration::ZERO, None), secs(120));
        for (raw, want) in [
            (10, secs(20)),
            (-5, secs(20)),
            (120, secs(120)),
            (120_000, secs(120)),
        ] {
            let info = Info {
                session_timeout: raw,
                ..Default::default()
            };
            assert_eq!(
                effective_session_ttl(Duration::ZERO, Some(&info)),
                want,
                "server value {raw}"
            );
        }
    }

    /// The DLL request_timeout rules: 20 s by default, and a value not below session_timeout
    /// becomes half the window.
    #[test]
    fn request_timeout_normalization() {
        let ms = Duration::from_millis;
        for (request, ttl, want) in [
            (secs(0), secs(120), DEFAULT_REQUEST_TIMEOUT),
            (secs(5), secs(120), secs(5)),
            (secs(10), ms(300), ms(150)),
            (secs(120), secs(120), secs(60)),
        ] {
            assert_eq!(
                normalize_request_timeout(request, ttl),
                want,
                "{request:?} {ttl:?}"
            );
        }
    }

    /// Final review M1: `Debug` of the configuration prints neither the login nor the password.
    #[test]
    fn config_debug_masks_credentials() {
        let cfg = ClientConfig::new("host:1", "SECRETLOGIN", "SECRETPASS");
        let text = format!("{cfg:?}");
        assert!(!text.contains("SECRETLOGIN"), "{text}");
        assert!(!text.contains("SECRETPASS"), "{text}");
        assert!(text.contains("host:1"), "{text}");
    }

    #[test]
    fn go_platform_names() {
        assert_eq!(go_os("macos"), "darwin");
        assert_eq!(go_os("linux"), "linux");
        assert_eq!(go_os("windows"), "windows");
        for (rust, little, want) in [
            ("x86_64", true, "amd64"),
            ("aarch64", true, "arm64"),
            ("x86", true, "386"),
            ("loongarch64", true, "loong64"),
            ("powerpc64", false, "ppc64"),
            ("powerpc64", true, "ppc64le"),
            ("mips", true, "mipsle"),
            ("mips64", false, "mips64"),
            ("riscv64", true, "riscv64"),
            ("s390x", false, "s390x"),
        ] {
            assert_eq!(go_arch(rust, little), want, "{rust}");
        }
    }

    #[test]
    fn default_client_info_uses_go_names() {
        let ci = default_client_info();
        assert!(ci.os.ends_with(' ') && ci.os.contains('/'), "{:?}", ci.os);
        assert!(!ci.os.starts_with("macos/"), "{:?}", ci.os);
        #[cfg(target_os = "linux")]
        assert!(!ci.computer_name.is_empty());
    }

    #[test]
    fn language_trailer_values() {
        assert_eq!(language_trailer("").unwrap(), 0);
        assert_eq!(language_trailer("ru").unwrap(), 0);
        assert_eq!(language_trailer("en").unwrap(), 1);
        let e = language_trailer("de").unwrap_err();
        assert_eq!(e.to_string(), "unknown language \"de\"");
    }

    async fn client_with_delay(delay: Duration) -> Client {
        let mut srv = Server::new();
        srv.startup = fixture("records/testdata/startup-demo.hex");
        let srv = Arc::new(srv);
        let cfg = ClientConfig {
            login: LOGIN.into(),
            password: PASSWORD.into(),
            rq_delay: delay,
            dial: Some(srv.dialer()),
            ..Default::default()
        };
        Client::dial(cfg).await.unwrap()
    }

    /// `ClientConfig::rq_delay` is the run default and the run option overrides it (the DLL's
    /// 100 ms default and 10 ms minimum).
    #[tokio::test]
    async fn run_rq_delay_default() {
        let ms = Duration::from_millis;
        let c = client_with_delay(ms(25)).await;
        assert_eq!(c.run_rq_delay(Duration::ZERO), ms(25));
        assert_eq!(c.run_rq_delay(ms(40)), ms(40));
        assert_eq!(
            client_with_delay(Duration::ZERO)
                .await
                .run_rq_delay(Duration::ZERO),
            ms(100)
        );
        assert_eq!(
            client_with_delay(ms(5)).await.run_rq_delay(Duration::ZERO),
            ms(10)
        );
        assert_eq!(c.run_rq_delay(ms(1)), ms(10));
    }

    /// The accounts of the E07 end-of-load tail decode like Go `TestSnapshotTailMatchesDLL`.
    #[test]
    fn accounts_decode_snapshot_tail() {
        let payload = fixture("testdata/snapshot-tail-live.hex");
        let (recs, err) = records::records(&payload);
        assert!(err.is_none(), "{err:?}");
        assert_eq!(recs.len(), 662, "the full E07 tail");
        let mut acc = accounts::Accounts::default();
        for rec in &recs {
            match rec.tag {
                TAG_CLIENT_NEW => drop(acc.decode_client_new(&rec.body).unwrap()),
                TAG_CLIENT_ASSET => drop(acc.decode_client_asset(&rec.body, None).unwrap()),
                TAG_OVERNIGHT => drop(acc.decode_overnight(&rec.body).unwrap()),
                TAG_UNION => drop(acc.decode_union(&rec.body).unwrap()),
                _ => {}
            }
        }
        let accounts = acc.accounts();
        assert!(
            accounts.len() == 1 && accounts[0].id == "TESTCLIEN",
            "{accounts:?}"
        );
        let positions = acc.money_positions();
        assert_eq!(positions.len(), 1);
        let p = &positions[0];
        assert_eq!(p.client, "TESTCLIEN");
        assert_eq!(p.asset, "FOND_MICEX");
        assert_eq!(p.register, "T0");
        assert!(!acc.overnight().status);
    }
}
