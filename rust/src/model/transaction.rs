//! Port of `native/model/transaction.go`.

/// The transaction number of `RQ_TRANSACT` (PDF 3.8). The DLL assigns its own
/// number to every transaction; the reply carries the server number for a
/// known outcome. It is `u64` as in Go (`model.TransactionID`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TransactionId(pub u64);

/// The process-local number this client gives every `RQ_TRANSACT` it sends (the DLL numbers
/// its transactions itself too). It is only reported in [`Error::OutcomeUnknown`] so that a
/// caller can tell unknown outcomes apart in its logs: it is never on the wire, it is not a
/// server transaction number and it cannot be passed to `cancel_order` and the other cancel
/// commands (they take a [`TransactionId`]).
///
/// [`Error::OutcomeUnknown`]: crate::Error::OutcomeUnknown
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct LocalTransactionId(pub u64);
