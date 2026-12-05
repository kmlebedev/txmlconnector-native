//! Port of `native/model/candle.go`.

use super::{Decimal, Symbol, Timestamp};

/// Candle is one OHLCV candle of `<candles>`.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Candle {
    /// Time of the event.
    pub time: Timestamp,
    /// Open.
    pub open: Decimal,
    /// Close.
    pub close: Decimal,
    /// High.
    pub high: Decimal,
    /// Low.
    pub low: Decimal,
    /// Volume.
    pub volume: i64,
    /// Present only when the record carried the extra value (I)
    pub open_interest: Option<i64>,
}

/// Candles is one `<candles>` callback of gethistorydata. Items are in the DLL order (chronological: oldest first); Status is the PDF 4.1 status (0..3).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Candles {
    /// Security identity (board and code).
    pub symbol: Symbol,
    /// Session-local security id.
    pub sec_id: u16,
    /// Period.
    pub period: i64,
    /// Status.
    pub status: i64,
    /// Items in wire order.
    pub items: Vec<Candle>,
    /// Warnings reports data that cannot be trusted as typed. The only warning today is "unknown candle period N": the wire time unit comes from `<candlekinds>`, so without the dictionary the candle Time is the zero instant instead of a silently guessed one (R8).
    pub warnings: Vec<String>,
    /// ZoneBias is the server time-zone bias (UTC = wall + bias). The items keep the UTC instants; the DLL renders the wall clock, so the renderer adds -ZoneBias to the date string. Nanoseconds as `i64` (Go `time.Duration`): it can be negative, so `std::time::Duration` does not fit.
    pub zone_bias: i64,
}
