//! The connection actor: one task owns the [`Conn`] and runs commands one at a time, which
//! gives Go-compatible cancellation (Go: the `Session` mutex held across a whole exchange).
//!
//! Rules:
//! 1. Before a command touches the stream the actor checks `tx.is_closed()`; a command whose
//!    caller is already gone is discarded and nothing is written.
//! 2. A started exchange is always completed. The actor never wraps a `Conn` call in
//!    `select!` or `tokio::time::timeout`, so a dropped caller drops only its `oneshot`
//!    receiver. Ordinary replies are discarded; an unobserved transaction outcome is passed to
//!    its retention callback. This keeps the byte stream in sync: `Conn` queues a late reply in
//!    `abandoned` only when its own timeout fires without consuming part of a frame.
//! 3. The reply timeout is `Conn`'s own request timeout; for `transact` it surfaces as
//!    `OutcomeUnknown` and the request is never retried.
//! 4. No lock is held across an `.await`, so the actor needs no mutex.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

#[cfg(test)]
use super::next_local_id;
use super::{ChangePasswordReply, Conn, MainReply, ServerTime, SubscribeItem, TxKind};
use crate::model::{LocalTransactionId, TransactionId};
use crate::transport::AsyncStream;
use crate::{Error, Result};

type BoxConn = Conn<Box<dyn AsyncStream>>;
type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Commands queued to the actor.
const QUEUE: usize = 64;

/// A unit of work run against the connection; it reports its own result through a `oneshot`.
type Job = Box<dyn for<'a> FnOnce(&'a mut BoxConn) -> BoxFuture<'a, ()> + Send>;

enum Command {
    Run(Job),
    Close(oneshot::Sender<()>),
}

/// Runs `f` on the connection unless the caller is gone, then reports the result (rule 1 and 2).
fn job<T, F>(tx: oneshot::Sender<Result<T>>, f: F) -> Job
where
    T: Send + 'static,
    F: for<'a> FnOnce(&'a mut BoxConn) -> BoxFuture<'a, Result<T>> + Send + 'static,
{
    Box::new(move |conn| {
        Box::pin(async move {
            if tx.is_closed() {
                return;
            }
            let r = f(conn).await;
            // The caller may have left meanwhile: the result is dropped.
            let _ = tx.send(r);
        })
    })
}

pub(crate) struct TransactionOutcomeCallbacks {
    save: Box<dyn FnOnce(Result<TransactionId>) + Send>,
    take: Box<dyn FnOnce() -> Option<Result<TransactionId>> + Send>,
}

impl TransactionOutcomeCallbacks {
    pub(crate) fn new(
        save: impl FnOnce(Result<TransactionId>) + Send + 'static,
        take: impl FnOnce() -> Option<Result<TransactionId>> + Send + 'static,
    ) -> Self {
        Self {
            save: Box::new(save),
            take: Box::new(take),
        }
    }
}

fn transaction_job(
    tx: oneshot::Sender<()>,
    local: LocalTransactionId,
    kind: TxKind,
    body: Vec<u8>,
    on_complete: impl FnOnce(Result<TransactionId>) + Send + 'static,
) -> Job {
    Box::new(move |conn| {
        Box::pin(async move {
            if tx.is_closed() {
                return;
            }
            let r = conn.transact_local(local.0, kind, &body).await;
            on_complete(r);
            let _ = tx.send(());
        })
    })
}

/// A cloneable handle to the connection actor.
#[derive(Clone)]
pub(crate) struct ConnHandle {
    tx: mpsc::Sender<Command>,
}

/// Starts the actor task that owns `conn`. Needs a Tokio runtime.
pub(crate) fn spawn(conn: BoxConn) -> ConnHandle {
    let (tx, rx) = mpsc::channel(QUEUE);
    tokio::spawn(run(conn, rx));
    ConnHandle { tx }
}

async fn run(mut conn: BoxConn, mut rx: mpsc::Receiver<Command>) {
    while let Some(cmd) = rx.recv().await {
        match cmd {
            Command::Run(j) => {
                j(&mut conn).await;
            }
            Command::Close(done) => {
                // Close the queue first so later calls fail fast with Closed.
                rx.close();
                let _ = conn.close().await;
                let _ = done.send(());
                return;
            }
        }
    }
    // Every handle is gone: the connection is dropped.
}

impl ConnHandle {
    /// Queues `f`; an error means nothing was queued.
    async fn enqueue<T, F>(&self, f: F) -> Result<oneshot::Receiver<Result<T>>>
    where
        T: Send + 'static,
        F: for<'a> FnOnce(&'a mut BoxConn) -> BoxFuture<'a, Result<T>> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Command::Run(job(tx, f)))
            .await
            .map_err(|_| Error::Closed)?;
        Ok(rx)
    }

    async fn exec<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: for<'a> FnOnce(&'a mut BoxConn) -> BoxFuture<'a, Result<T>> + Send + 'static,
    {
        self.enqueue(f).await?.await.map_err(|_| Error::Closed)?
    }

    /// Sends one request and waits for its reply.
    pub(crate) async fn request(&self, typ: u8, payload: Vec<u8>) -> Result<Vec<u8>> {
        self.exec(move |c| Box::pin(async move { c.request(typ, &payload).await }))
            .await
    }

    /// Sends RQ_TRANSACT once; never retried.
    ///
    /// Once the command is queued the transaction may be written at any moment, so if the
    /// actor task disappears before it reports (a panic), the outcome is unknown, not a
    /// definite failure: the caller must not resend the order. Only a failed enqueue (nothing
    /// was queued, nothing was sent) is a plain [`Error::Closed`].
    #[cfg(test)]
    pub(crate) async fn transact(&self, kind: TxKind, body: Vec<u8>) -> Result<TransactionId> {
        let saved = std::sync::Arc::new(std::sync::Mutex::new(None));
        let sink = std::sync::Arc::clone(&saved);
        self.transact_observed(
            LocalTransactionId(next_local_id()),
            kind,
            body,
            TransactionOutcomeCallbacks::new(
                move |outcome| *sink.lock().unwrap() = Some(outcome),
                move || saved.lock().unwrap().take(),
            ),
        )
        .await
    }

    /// Sends a transaction whose local number was allocated when its public handle was built.
    /// The completed outcome is retained before the awaiting caller is notified, so dropping the
    /// receiver cannot lose it, including after the notification has been sent.
    pub(crate) async fn transact_observed(
        &self,
        local: LocalTransactionId,
        kind: TxKind,
        body: Vec<u8>,
        callbacks: TransactionOutcomeCallbacks,
    ) -> Result<TransactionId> {
        let TransactionOutcomeCallbacks { save, take } = callbacks;
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Command::Run(transaction_job(tx, local, kind, body, save)))
            .await
            .map_err(|_| Error::Closed)?;
        match rx.await {
            Ok(()) => take().unwrap_or_else(|| {
                Err(Error::OutcomeUnknown {
                    local_id: local,
                    cause: Box::new(Error::Protocol(
                        "connection actor completed without retaining the result".into(),
                    )),
                })
            }),
            Err(_) => take().unwrap_or_else(|| {
                Err(Error::OutcomeUnknown {
                    local_id: local,
                    cause: Box::new(Error::Protocol(
                        "connection actor stopped before it reported the result".into(),
                    )),
                })
            }),
        }
    }

    /// Sends a request without waiting for a reply.
    pub(crate) async fn send_only(&self, typ: u8, payload: Vec<u8>) -> Result<()> {
        self.exec(move |c| Box::pin(async move { c.send_only(typ, &payload).await }))
            .await
    }

    /// Reconnects the session on `stream` (the DLL short recovery path), bounded by `limit`
    /// and the request timeout. The bound is applied inside the actor, so a started attempt is
    /// never cancelled from outside (rule 2).
    pub(crate) async fn restore(
        &self,
        stream: Box<dyn AsyncStream>,
        login: String,
        limit: Duration,
    ) -> Result<()> {
        self.exec(move |c| Box::pin(async move { c.restore_within(stream, &login, limit).await }))
            .await
    }

    /// Installs `conn` (a new session after a full login) in place of the current connection,
    /// which is closed. Queued commands run on the new connection.
    pub(crate) async fn replace(&self, conn: BoxConn) -> Result<()> {
        self.exec(move |c| {
            let old = std::mem::replace(c, conn);
            Box::pin(async move {
                let _ = old.close().await;
                Ok(())
            })
        })
        .await
    }

    /// Shuts the connection down and detaches it, so later requests and restores fail with
    /// [`Error::NotConnected`] until [`ConnHandle::replace`] installs a new session (Go: the
    /// connection detached after a failed relogin).
    pub(crate) async fn detach(&self) -> Result<()> {
        self.exec(|c| Box::pin(async move { c.detach().await }))
            .await
    }

    /// Closes the connection and stops the actor. The close runs even if this future is
    /// dropped once queued; later calls fail with [`Error::Closed`].
    pub(crate) async fn close(&self) {
        let (done, rx) = oneshot::channel();
        if self.tx.send(Command::Close(done)).await.is_ok() {
            let _ = rx.await;
        }
    }

    /// RQ_TIME.
    pub(crate) async fn time(&self) -> Result<ServerTime> {
        self.exec(|c| Box::pin(async move { c.time().await })).await
    }

    /// RQ_STARTUP.
    pub(crate) async fn startup(&self) -> Result<Vec<u8>> {
        self.exec(|c| Box::pin(async move { c.startup().await }))
            .await
    }

    /// RQ_MAIN.
    pub(crate) async fn main(&self) -> Result<MainReply> {
        self.exec(|c| Box::pin(async move { c.main().await })).await
    }

    /// RQ_SUBSCRIBE.
    pub(crate) async fn subscribe(&self, items: Vec<SubscribeItem>) -> Result<()> {
        self.exec(move |c| Box::pin(async move { c.subscribe(&items).await }))
            .await
    }

    /// RQ_HISTORY_EXT.
    pub(crate) async fn history_ext(&self, payload: Vec<u8>) -> Result<()> {
        self.exec(move |c| Box::pin(async move { c.history_ext(&payload).await }))
            .await
    }

    /// RQ_SUBSCRIBE_TICKS.
    pub(crate) async fn subscribe_ticks(&self, payload: Vec<u8>) -> Result<()> {
        self.exec(move |c| Box::pin(async move { c.subscribe_ticks(&payload).await }))
            .await
    }

    /// RQ_TICKS.
    pub(crate) async fn poll_ticks(&self, payload: Vec<u8>) -> Result<Vec<u8>> {
        self.exec(move |c| Box::pin(async move { c.poll_ticks(&payload).await }))
            .await
    }

    /// RQ_SEC_SPEC.
    pub(crate) async fn sec_spec(&self, sec_ids: Vec<u16>) -> Result<Vec<u8>> {
        self.exec(move |c| Box::pin(async move { c.sec_spec(&sec_ids).await }))
            .await
    }

    /// RQ_CLIENT_LIMITS.
    pub(crate) async fn client_limits(&self, client_id: i64) -> Result<Vec<u8>> {
        self.exec(move |c| Box::pin(async move { c.client_limits(client_id).await }))
            .await
    }

    /// RQ_INQUIRE_UT, inflated.
    pub(crate) async fn inquire_ut(&self, category: u8) -> Result<Vec<u8>> {
        self.exec(move |c| Box::pin(async move { c.inquire_ut(category).await }))
            .await
    }

    /// RQ_CHANGE_PWD.
    pub(crate) async fn change_password(
        &self,
        old_password: String,
        new_password: String,
    ) -> Result<ChangePasswordReply> {
        self.exec(move |c| {
            Box::pin(async move { c.change_password(&old_password, &new_password).await })
        })
        .await
    }

    /// RQ_MAKE_COND_OWN.
    pub(crate) async fn make_cond_own(&self, transaction_id: i32) -> Result<()> {
        self.exec(move |c| Box::pin(async move { c.make_cond_own(transaction_id).await }))
            .await
    }

    /// RQ_OPTION_FAMILIES.
    pub(crate) async fn option_families(&self, sec_id: u16) -> Result<()> {
        self.exec(move |c| Box::pin(async move { c.option_families(sec_id).await }))
            .await
    }

    /// RQ_FAMILY_STRIKES.
    pub(crate) async fn family_strikes(&self, sec_id: u16, family_id: i64) -> Result<()> {
        self.exec(move |c| Box::pin(async move { c.family_strikes(sec_id, family_id).await }))
            .await
    }

    /// RQ_CERTAIN_OPTIONS.
    pub(crate) async fn certain_options(&self, opt_codes: Vec<String>) -> Result<()> {
        self.exec(move |c| {
            Box::pin(async move {
                let codes: Vec<&str> = opt_codes.iter().map(String::as_str).collect();
                c.certain_options(&codes).await
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::session::{Config, RQ_MAIN, RQ_STARTUP, RQ_TIME, RQ_TRANSACT};
    use crate::testserver::{LOGIN, PASSWORD, Server};

    async fn connect(srv: &Arc<Server>, request_timeout: Duration) -> ConnHandle {
        let stream = srv.dialer()("x".into()).await.unwrap();
        let cfg = Config {
            login: LOGIN.into(),
            password: PASSWORD.into(),
            request_timeout,
            ..Default::default()
        };
        let (conn, _) = Conn::login(stream, &cfg).await.unwrap();
        spawn(conn)
    }

    fn types(srv: &Server) -> Vec<u8> {
        srv.requests().iter().map(|r| r.typ).collect()
    }

    #[tokio::test]
    async fn drop_before_write_sends_nothing() {
        let mut srv = Server::new();
        srv.main_delay = Duration::from_millis(200);
        let srv = Arc::new(srv);
        let h = connect(&srv, Duration::from_secs(10)).await;

        let h1 = h.clone();
        let main = tokio::spawn(async move { h1.request(RQ_MAIN, Vec::new()).await });
        // Wait until the server has seen RQ_MAIN: the actor is now inside that exchange.
        while !types(&srv).contains(&RQ_MAIN) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // Queue RQ_TIME behind it, then abandon the caller before the actor reaches it.
        let h2 = h.clone();
        let time = tokio::spawn(async move { h2.request(RQ_TIME, Vec::new()).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        time.abort();
        let _ = time.await;

        main.await.unwrap().unwrap();
        // A later exchange proves the actor passed the discarded command.
        h.request(RQ_STARTUP, Vec::new()).await.unwrap();
        assert!(!types(&srv).contains(&RQ_TIME), "{:?}", types(&srv));
        assert!(srv.errors().is_empty(), "{:?}", srv.errors());
    }

    #[tokio::test]
    async fn drop_after_write_keeps_stream_in_sync() {
        let mut srv = Server::new();
        srv.startup = b"startup-reply".to_vec();
        let srv = Arc::new(srv);
        srv.set_reply_delay(RQ_TIME, Duration::from_millis(300));
        let h = connect(&srv, Duration::from_secs(10)).await;

        let r =
            tokio::time::timeout(Duration::from_millis(50), h.request(RQ_TIME, Vec::new())).await;
        assert!(r.is_err(), "the caller must time out first");
        // The abandoned exchange completes in the actor; the next one gets its own reply.
        let got = h.request(RQ_STARTUP, Vec::new()).await.unwrap();
        assert_eq!(got, b"startup-reply");
        assert_eq!(types(&srv)[2..], [RQ_TIME, RQ_STARTUP]);
        assert!(srv.errors().is_empty(), "{:?}", srv.errors());
    }

    #[tokio::test]
    async fn transact_timeout_is_outcome_unknown_without_retry() {
        let srv = Server::new();
        srv.handle(RQ_TRANSACT, |_| {
            (crate::wire::KIND_REPLY, vec![0, 0, 0, 0, 0])
        });
        // The reply comes 150 ms after the 300 ms timeout; the follow-up RQ_TIME then gets
        // its own reply after Conn skips the late RQ_TRANSACT one.
        srv.set_reply_delay(RQ_TRANSACT, Duration::from_millis(450));
        let srv = Arc::new(srv);
        let h = connect(&srv, Duration::from_millis(300)).await;

        let err = h
            .transact(TxKind::NEW_ORDER, b"body".to_vec())
            .await
            .unwrap_err();
        match err {
            Error::OutcomeUnknown { local_id, cause } => {
                assert!(local_id.0 > 0);
                assert!(matches!(*cause, Error::Timeout), "{cause:?}");
            }
            other => panic!("{other:?}"),
        }
        let n = srv
            .requests()
            .iter()
            .filter(|r| r.typ == RQ_TRANSACT)
            .count();
        assert_eq!(n, 1);
        h.request(RQ_TIME, Vec::new()).await.unwrap();
        let n = srv
            .requests()
            .iter()
            .filter(|r| r.typ == RQ_TRANSACT)
            .count();
        assert_eq!(n, 1, "no retry");
    }

    #[tokio::test]
    async fn transaction_outcome_survives_receiver_drop_after_send() {
        let srv = Server::new();
        srv.handle(RQ_TRANSACT, |_| {
            (crate::wire::KIND_REPLY, vec![0x00, 0x10, 0x00, 0x10])
        });
        let srv = Arc::new(srv);
        let stream = srv.dialer()("x".into()).await.unwrap();
        let cfg = Config {
            login: LOGIN.into(),
            password: PASSWORD.into(),
            request_timeout: Duration::from_secs(5),
            ..Default::default()
        };
        let (mut conn, _) = Conn::login(stream, &cfg).await.unwrap();
        let (tx, rx) = oneshot::channel();
        let saved = Arc::new(std::sync::Mutex::new(None));
        let sink = Arc::clone(&saved);
        let job = transaction_job(
            tx,
            LocalTransactionId(7),
            TxKind::NEW_ORDER,
            b"body".to_vec(),
            move |outcome| *sink.lock().unwrap() = Some(outcome),
        );

        job(&mut conn).await;
        drop(rx);

        let saved = saved.lock().unwrap().take();
        assert!(
            matches!(saved, Some(Ok(TransactionId(1)))),
            "the completed result must not be lost with an unread oneshot value: {saved:?}"
        );
        assert!(srv.errors().is_empty(), "{:?}", srv.errors());
    }

    #[tokio::test]
    async fn close_stops_the_actor() {
        let srv = Arc::new(Server::new());
        let h = connect(&srv, Duration::from_secs(5)).await;
        h.close().await;
        assert!(matches!(h.time().await, Err(Error::Closed)));
    }

    #[tokio::test]
    async fn transact_after_close_is_plain_closed() {
        let srv = Arc::new(Server::new());
        let h = connect(&srv, Duration::from_secs(5)).await;
        h.close().await;
        // Nothing was enqueued, so nothing can have been sent: a definite failure.
        let err = h
            .transact(TxKind::NEW_ORDER, b"x".to_vec())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Closed), "{err:?}");
        let n = srv
            .requests()
            .iter()
            .filter(|r| r.typ == RQ_TRANSACT)
            .count();
        assert_eq!(n, 0);
    }

    /// A transact that was already queued when the actor task died must not look like a
    /// definite failure: the caller could resend the order.
    #[tokio::test]
    async fn transact_queued_when_actor_dies_is_outcome_unknown() {
        let srv = Arc::new(Server::new());
        let h = connect(&srv, Duration::from_secs(5)).await;

        // Job 1 holds the actor until the gate opens, then panics (the actor task exits).
        let (gate_tx, gate_rx) = oneshot::channel::<()>();
        let (started_tx, started_rx) = oneshot::channel::<()>();
        let h1 = h.clone();
        let blocker = tokio::spawn(async move {
            let _ = h1
                .exec::<(), _>(move |_c| {
                    Box::pin(async move {
                        let _ = started_tx.send(());
                        let _ = gate_rx.await;
                        panic!("actor job panics on purpose");
                    })
                })
                .await;
        });
        // Job 1 is running inside the actor: the queue is empty again.
        started_rx.await.unwrap();
        // Job 2 is queued behind it.
        let h2 = h.clone();
        let tx_task =
            tokio::spawn(async move { h2.transact(TxKind::NEW_ORDER, b"body".to_vec()).await });
        // Job 2 is waiting in the queue (one slot used).
        while h.tx.capacity() != QUEUE - 1 {
            tokio::task::yield_now().await;
        }
        gate_tx.send(()).unwrap();

        let err = tx_task.await.unwrap().unwrap_err();
        match err {
            Error::OutcomeUnknown { local_id, cause } => {
                assert!(local_id.0 > 0);
                assert!(
                    !cause.is_transport(),
                    "cause must not look retryable: {cause:?}"
                );
            }
            other => panic!("want OutcomeUnknown, got {other:?}"),
        }
        let _ = blocker.await;
        let n = srv
            .requests()
            .iter()
            .filter(|r| r.typ == RQ_TRANSACT)
            .count();
        assert_eq!(n, 0, "the queued transaction was never written");
    }
}
