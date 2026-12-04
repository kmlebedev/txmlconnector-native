//! Port of `native/model/tick.go`.

use super::{Decimal, Symbol, Timestamp};

/// Tick is one `<tick>` of subscribe_ticks (S: RQ_MAIN 0x5a). Board is the board code resolved from the catalog (also stored in Symbol.Board). Period/BuySell are the D fields; OpenInterest is not in the S layout (I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Tick {
    /// Security identity (board and code).
    pub symbol: Symbol,
    /// Board code.
    pub board: String,
    /// Session-local security id.
    pub sec_id: u16,
    /// Exchange trade number.
    pub trade_no: i64,
    /// Time of the event.
    pub time: Timestamp,
    /// Price.
    pub price: Decimal,
    /// Quantity in lots.
    pub quantity: i64,
    /// Period.
    pub period: u8,
    /// Side: `B` or `S`; 0 when absent.
    pub buy_sell: u8,
    /// Open interest.
    pub open_interest: Option<i64>,
}

/// Ticks is one 0x5a record batch: one RQ_MAIN record can carry several ticks and the connector renders one `<ticks>` callback for the batch (S).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ticks {
    /// Items in wire order.
    pub items: Vec<Tick>,
}
