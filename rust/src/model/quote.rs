//! Port of `native/model/quote.go`.

use super::{Decimal, Symbol};

/// Quote is one price level of an order book snapshot (PDF 4.9). Buy/Sell hold the level quantity of their side; -1 marks a level deletion (PDF 4.9: buy/sell = -1, no separate flag). Yield is the level yield when the mode carries one; nil renders the DLL default 0.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Quote {
    /// Security identity (board and code).
    pub symbol: Symbol,
    /// Session-local security id.
    pub sec_id: u16,
    /// Price.
    pub price: Decimal,
    /// Source.
    pub source: String,
    /// Yield.
    pub r#yield: Option<i64>,
    /// Buy.
    pub buy: i64,
    /// Sell.
    pub sell: i64,
}

/// Quotes is one `<quotes>` callback: the whole order book snapshot of a security on one board, levels in wire order (buy levels, then sell levels).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Quotes {
    /// Security identity (board and code).
    pub symbol: Symbol,
    /// Session-local security id.
    pub sec_id: u16,
    /// Board code.
    pub board: String,
    /// Levels.
    pub levels: Vec<Quote>,
}
