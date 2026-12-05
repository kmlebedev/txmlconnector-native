//! Port of `native/model/rps.go`.

use super::{Decimal, Symbol, TransactionId};

/// A newrpsorder command. The RPS/REPO payloads are O-pinned only for the base fields (rps.md); the repo-term/rate/value/discount offsets are I and are sent as the oracle zeros.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NewRpsOrder {
    /// Security identity (board and code).
    pub symbol: Symbol,
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Side: `B` or `S`; 0 when absent.
    pub buy_sell: u8,
    /// Price.
    pub price: Decimal,
    /// Quantity in lots.
    pub quantity: i64,
}

/// A newrepoorder command; see [`NewRpsOrder`] for the O/I status of the fields.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NewRepoOrder {
    /// Security identity (board and code).
    pub symbol: Symbol,
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Side: `B` or `S`; 0 when absent.
    pub buy_sell: u8,
    /// Price.
    pub price: Decimal,
    /// Quantity in lots.
    pub quantity: i64,
    /// Repo term.
    pub repo_term: i64,
    /// Repo rate.
    pub repo_rate: Decimal,
    /// Start disc.
    pub start_disc: Decimal,
    /// Lower disc.
    pub lower_disc: Decimal,
    /// Upper disc.
    pub upper_disc: Decimal,
    /// 'Y'/'N'; default N.
    pub block: u8,
}

/// RpsTradeForExecution is the PDF 5.7 event (`<negdeal>`); the fields are the D-literals, the exact XML order is I (no oracle capture).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RpsTradeForExecution {
    /// Server transaction number.
    pub transaction_id: TransactionId,
    /// Session-local security id.
    pub sec_id: u16,
    /// Union code.
    pub union: String,
    /// Client code.
    pub client: String,
    /// Board code.
    pub board: String,
    /// Security code.
    pub sec_code: String,
    /// Side: `B` or `S`; 0 when absent.
    pub buy_sell: u8,
    /// Price.
    pub price: Decimal,
    /// Volume.
    pub volume: i64,
    /// Repo term.
    pub repo_term: i64,
    /// Repo rate.
    pub repo_rate: Decimal,
    /// Repo value.
    pub repo_value: Decimal,
    /// Repo2 value.
    pub repo2_value: Decimal,
}

/// ExecutionReport is the PDF 5.8 event (`<report>`); D-literals only, XML I.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ExecutionReport {
    /// Server transaction number.
    pub transaction_id: TransactionId,
    /// Report no.
    pub report_no: i64,
    /// Report kind.
    pub report_kind: i64,
    /// Report type.
    pub report_type: i64,
    /// Repo trade no.
    pub repo_trade_no: i64,
    /// Repo value.
    pub repo_value: Decimal,
    /// Repo2 value.
    pub repo2_value: Decimal,
}
