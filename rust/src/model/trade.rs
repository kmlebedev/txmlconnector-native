//! Port of `native/model/trade.go`.

use super::{AllTrade, Decimal, Timestamp};

/// Trade is one trade of the market feed subscribed with `<alltrades>`.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Trade {
    /// Session-local security id.
    pub sec_id: u16,
    /// Board code from the RQ_STARTUP dictionary.
    pub board: String,
    /// Security code.
    pub sec_code: String,
    /// Exchange trade number.
    pub trade_no: i64,
    /// Time is the trade instant in UTC: the server wall clock shifted by the server time-zone bias from RQ_TIME.
    pub time: Timestamp,
    /// WallTime is the server wall clock in seconds, the value the DLL prints in `<time>`; it falls back to the trading day when the record had none.
    pub wall_time: i64,
    /// Millis is the milliseconds of `<time>` from the wire; 1000 means the record carried none.
    pub millis: u16,
    /// Price.
    pub price: Decimal,
    /// Quantity in lots.
    pub quantity: i64,
    /// 'B', 'S' or 0.
    pub buy_sell: u8,
    /// 'O', 'N', 'C' or 0.
    pub period: u8,
    /// Open interest.
    pub open_interest: i64,
    /// Has open interest.
    pub has_open_interest: bool,
    /// Raw is the R_ALLTRADE record the trade was decoded from; it keeps the fields `<alltrades>` does not emit (Field2, Text, ...).
    pub raw: AllTrade,
}
