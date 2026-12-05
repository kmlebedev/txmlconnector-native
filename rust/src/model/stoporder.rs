//! Port of `native/model/stoporder.go`.

use super::{Decimal, Symbol, Timestamp, TransactionId};

/// NewCondOrder is the newcondorder command (PDF 3.9).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NewCondOrder {
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Security identity (board and code).
    pub symbol: Symbol,
    /// Price.
    pub price: Decimal,
    /// Quantity in lots.
    pub quantity: i64,
    /// Side: `B` or `S`; 0 when absent.
    pub buy_sell: u8,
    /// Cond type.
    pub cond_type: String,
    /// Cond value.
    pub cond_value: Decimal,
    /// Valid after.
    pub valid_after: Option<Timestamp>,
    /// Valid before.
    pub valid_before: Option<Timestamp>,
    /// Broker reference.
    pub broker_ref: String,
}

/// StopLoss are the stop-loss parameters of newstoporder (PDF 3.10); the oracle payload carries activationprice/orderprice/quantity for this leg.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StopLoss {
    /// Activation price.
    pub activation_price: Decimal,
    /// Order price.
    pub order_price: Decimal,
    /// Quantity in lots.
    pub quantity: i64,
}

/// TakeProfit are the take-profit parameters; the oracle payload carries its activationprice (and a quantity byte, I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TakeProfit {
    /// Activation price.
    pub activation_price: Decimal,
    /// Quantity in lots.
    pub quantity: i64,
}

/// NewStopOrder is the newstoporder command (PDF 3.10). Both legs are optional (the DLL accepts SL-only and TP-only commands); at least one is required.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NewStopOrder {
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Security identity (board and code).
    pub symbol: Symbol,
    /// Quantity in lots.
    pub quantity: i64,
    /// Side: `B` or `S`; 0 when absent.
    pub buy_sell: u8,
    /// Stop loss.
    pub stop_loss: Option<StopLoss>,
    /// Take profit.
    pub take_profit: Option<TakeProfit>,
    /// Linked order no.
    pub linked_order_no: u64,
    /// Broker reference.
    pub broker_ref: String,
}

/// StopOrder is one `<stoporder>` of the `<orders>` callback (PDF 4.10, R_STOP 0x54; only the oracle-rendered fields are typed, the rest is I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StopOrder {
    /// Server transaction number.
    pub transaction_id: TransactionId,
    /// Mask and the presence flags are needed for the mask-aware render: a status-only update must not print fields the record does not carry.
    pub mask: u64,
    /// Has sec.
    pub has_sec: bool,
    /// Has board.
    pub has_board: bool,
    /// Has client.
    pub has_client: bool,
    /// Has buy sell.
    pub has_buy_sell: bool,
    /// Has status.
    pub has_status: bool,
    /// Session-local security id.
    pub sec_id: u16,
    /// Board code.
    pub board: String,
    /// Security code.
    pub sec_code: String,
    /// Union code.
    pub union: String,
    /// Client code.
    pub client: String,
    /// Side: `B` or `S`; 0 when absent.
    pub buy_sell: u8,
    /// Author.
    pub author: String,
    /// Status.
    pub status: i64,
    /// Withdraw time.
    pub withdraw_time: i64,
    /// Result text of the server.
    pub result: String,
}
