use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use super::Client;
use crate::Result;
use crate::model::{LocalTransactionId, TransactionId};
use crate::session::{TransactionOutcomeCallbacks, next_local_id};

type BoxFuture<T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'static>>;

/// A transaction with a process-local number allocated before it can be written.
///
/// The usual `client.new_order(req).await` form is unchanged. Save the handle's local number
/// before awaiting if the future may be cancelled; after cancellation, use
/// [`Client::take_transaction_outcome`] to retrieve a result that reached the connection actor.
#[must_use = "the transaction is sent only when the handle is awaited"]
pub struct PendingTransaction<T> {
    local_id: LocalTransactionId,
    future: BoxFuture<T>,
}

impl<T> PendingTransaction<T> {
    /// The process-local number of this transaction, known before anything is sent.
    pub fn local_id(&self) -> LocalTransactionId {
        self.local_id
    }
}

impl<T> Future for PendingTransaction<T> {
    type Output = Result<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.get_mut().future.as_mut().poll(cx)
    }
}

impl Client {
    pub(super) fn pending_transaction<T, F, Fut>(&self, f: F) -> PendingTransaction<T>
    where
        T: Send + 'static,
        F: FnOnce(Client, LocalTransactionId) -> Fut,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        let local_id = LocalTransactionId(next_local_id());
        let future = Box::pin(f(self.clone(), local_id));
        PendingTransaction { local_id, future }
    }

    pub(super) fn transaction_outcome_sink(
        &self,
        local_id: LocalTransactionId,
    ) -> TransactionOutcomeCallbacks {
        let save_inner = std::sync::Arc::downgrade(&self.inner);
        let take_inner = std::sync::Arc::downgrade(&self.inner);
        TransactionOutcomeCallbacks::new(
            move |outcome| {
                if let Some(inner) = save_inner.upgrade() {
                    inner
                        .transaction_outcomes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(local_id, outcome);
                }
            },
            move || {
                take_inner
                    .upgrade()?
                    .transaction_outcomes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&local_id)
            },
        )
    }

    /// Takes the result of a transaction whose awaited future was dropped after the request
    /// reached the connection actor. The result is removed, so a second call returns `None`.
    /// `None` also means that the exchange is still running or that a dropped command was
    /// discarded before its write. Callers should eventually take every cancelled transaction's
    /// outcome: unread entries are retained for the lifetime of the client. Do not call this
    /// while its [`PendingTransaction`] is still alive: taking the result transfers it away
    /// from the awaiting caller.
    pub fn take_transaction_outcome(
        &self,
        id: LocalTransactionId,
    ) -> Option<Result<TransactionId>> {
        self.inner
            .transaction_outcomes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
    }
}
