//! Port of `native/model/transaction.go`.

/// The transaction number of `RQ_TRANSACT` (PDF 3.8). The DLL assigns its own
/// number to every transaction; the reply carries the server number for a
/// known outcome. It is `u64` as in Go (`model.TransactionID`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TransactionId(pub u64);
