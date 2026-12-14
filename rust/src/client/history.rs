//! Port of `native/client_history.go`: candle history (gethistorydata).
//!
//! The request is RQ_HISTORY_EXT; the server answers it empty and streams the R_HISTORY
//! records through RQ_MAIN, so some other task has to poll ([`Client::run`] or
//! [`Client::poll`]). The decoder hands the parts to the collector registered here.

use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::{Client, State};
use crate::model::{Candles, Symbol};
use crate::records::{self, CandlesRecord};
use crate::session::history_ext_payload;
use crate::{Error, Result};

/// One gethistorydata query (Go `HistoryRequest`).
///
/// Go keeps `Period` and `Count` as `int` and truncates them on the wire; here they have the
/// wire widths, so an out-of-range value cannot be written by mistake.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct HistoryRequest {
    /// The security (board code and seccode).
    pub symbol: Symbol,
    /// The candle kind id from `<candlekinds>`.
    pub period: u8,
    /// How many candles to ask for.
    pub count: u16,
    /// Asks the server to restart the series (the DLL `reset` attribute).
    pub reset: bool,
}

impl HistoryRequest {
    /// A request without reset; set [`HistoryRequest::reset`] when needed.
    pub fn new(symbol: Symbol, period: u8, count: u16) -> Self {
        Self {
            symbol,
            period,
            count,
            reset: false,
        }
    }
}

/// The identity of one series on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct HistoryKey {
    sec_id: u16,
    board: u16,
    period: u8,
}

/// The parts of one pending request and the way to wake its waiter (Go `historyCollector`).
pub(super) struct HistoryCollector {
    /// Tells apart a collector from a later one under the same key, so the cleanup of a gone
    /// waiter never removes its successor (Go compares the pointers).
    token: u64,
    parts: Vec<CandlesRecord>,
    tx: oneshot::Sender<Result<Candles>>,
}

impl State {
    /// Called by the candles decoder under the client lock (Go `addHistoryPart`): collects the
    /// part and, on the final status, completes the waiter with the merged chronological
    /// series. Parts nobody waits for are dropped.
    pub(super) fn add_history_part(&mut self, part: CandlesRecord) {
        let key = HistoryKey {
            sec_id: part.sec_id,
            board: part.board,
            period: part.period,
        };
        let status = part.status;
        let Some(coll) = self.history.get_mut(&key) else {
            return;
        };
        coll.parts.push(part);
        if status == 2 {
            return;
        }
        let Some(coll) = self.history.remove(&key) else {
            return;
        };
        let candles = records::combine_candles(&coll.parts, self.catalog.as_ref(), self.bias);
        // The waiter may be gone already.
        let _ = coll.tx.send(Ok(candles));
    }

    /// Wakes every waiting `history` with the error `make` builds and forgets the collectors
    /// (Go `failHistoryParts`): after a relogin or a close the old collectors can never
    /// complete.
    pub(super) fn fail_history_parts(&mut self, make: impl Fn() -> Error) {
        for (_, coll) in self.history.drain() {
            let _ = coll.tx.send(Err(make()));
        }
    }
}

/// Removes the collector of a request that ended without its final part (a failed exchange or a
/// dropped future). Only the collector of this very request is removed.
struct CollectorGuard<'a> {
    client: &'a Client,
    key: HistoryKey,
    token: u64,
    armed: bool,
}

impl Drop for CollectorGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut s = self.client.lock();
        if s.history
            .get(&self.key)
            .is_some_and(|c| c.token == self.token)
        {
            s.history.remove(&self.key);
        }
    }
}

impl Client {
    /// Runs gethistorydata like the DLL: sends RQ_HISTORY_EXT and waits for the RQ_MAIN candle
    /// records. Parts with status 2 are collected and merged into one chronological
    /// [`Candles`]; `run` does not emit the individual parts as events.
    ///
    /// The result only arrives while somebody polls ([`Client::run`] or [`Client::poll`]). One
    /// series (security and period) can have one request in flight. A full
    /// [`Client::reconnect`] ends the wait with [`Error::Recovered`] and [`Client::close`] with
    /// [`Error::ClientClosed`].
    ///
    /// Dropping the future gives the wait up: it never cancels an exchange in flight (the
    /// session task finishes it), so the connection stays in sync; the late candles are
    /// discarded.
    ///
    /// At most [`ClientConfig::history_concurrency`](crate::ClientConfig::history_concurrency) calls are in flight; the others wait for a
    /// slot before they send anything (dropping a waiting future sends nothing). A call keeps
    /// its slot until its candles arrive, it is dropped, a reconnect or close: wrap mass loads
    /// in a timeout so a series the server never answers cannot hold a slot.
    ///
    /// The plain RQ_HISTORY (11) direct-reply fallback of the plan is I: the live r14/r15
    /// captures show only the EXT exchange (S), and the plain request is not sent by the DLL.
    pub async fn history(&self, req: HistoryRequest) -> Result<Candles> {
        // Take the slot first: the catalog lookup below must see the session the request is
        // sent on, and the wait may span a recovery. The semaphore is never closed.
        let _slot = match &self.inner.history_slots {
            Some(slots) => Some(slots.acquire().await.map_err(|_| Error::Closed)?),
            None => None,
        };
        // The catalog is mutated by the poll under the lock, so the lookup is guarded.
        let (sec_id, board) = {
            let s = self.lock();
            let Some(catalog) = s.catalog.as_ref() else {
                return Err(Error::NotConnected);
            };
            let Some((sec, board)) = catalog.lookup(&req.symbol.board, &req.symbol.sec_code) else {
                return Err(Error::InvalidArgument(format!(
                    "transaq: unknown security {}",
                    req.symbol
                )));
            };
            (sec.sec_id, board.num)
        };
        let key = HistoryKey {
            sec_id,
            board,
            period: req.period,
        };
        let (tx, rx) = oneshot::channel();
        let token = {
            let mut s = self.lock();
            if s.recovering {
                return Err(Error::Recovering);
            }
            if s.history.contains_key(&key) {
                return Err(Error::InvalidArgument(
                    "transaq: history request is already in flight".into(),
                ));
            }
            s.next_history_token += 1;
            let token = s.next_history_token;
            s.history.insert(
                key,
                HistoryCollector {
                    token,
                    parts: Vec::new(),
                    tx,
                },
            );
            token
        };
        let mut guard = CollectorGuard {
            client: self,
            key,
            token,
            armed: true,
        };
        let payload = history_ext_payload(req.reset, sec_id, board, req.period, req.count);
        self.inner.conn.history_ext(payload).await?;
        let result = rx.await;
        // The completer (or a reset) already removed the collector.
        guard.armed = false;
        match result {
            Ok(r) => r,
            // The collector was dropped without an answer: nothing can complete it any more.
            Err(_) => Err(Error::Closed),
        }
    }

    /// Runs [`Client::history`] in a background task (Go `StartHistory`, with the task handle
    /// instead of the `onDone` callback): the XML command returns before the data arrives, as
    /// the DLL does (S r14: result 7.310, candles 7.340).
    ///
    /// Needs a Tokio runtime. The task is independent of the caller: dropping the handle lets
    /// it run to its end, aborting it gives the wait up without cancelling the exchange in
    /// flight. Unlike Go, which returns the "connection is being recovered" error before it
    /// starts, every failure arrives through the handle.
    pub fn start_history(&self, req: HistoryRequest) -> JoinHandle<Result<Candles>> {
        let client = self.clone();
        tokio::spawn(async move { client.history(req).await })
    }
}
