//! Port of `native/model/order.go`.

use super::{Decimal, Symbol, Timestamp, TransactionId};

/// NewOrder is a neworder command (PDF 3.8).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NewOrder {
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Security identity (board and code).
    pub symbol: Symbol,
    /// Price.
    pub price: Decimal,
    /// Hidden.
    pub hidden: i64,
    /// Quantity in lots.
    pub quantity: i64,
    /// Side: `B` or `S`; 0 when absent.
    pub buy_sell: u8,
    /// By market.
    pub by_market: bool,
    /// Use credit.
    pub use_credit: bool,
    /// No split.
    pub no_split: bool,
    /// PutInQueue|FOK|IOC.
    pub unfilled: String,
    /// Exp date.
    pub exp_date: Option<Timestamp>,
    /// Broker reference.
    pub broker_ref: String,
}

/// Order is one `<order>` of the `<orders>` feed (PDF 4.10). Only the fields the DLL render shows are typed; the rest of the 52-read body is I (orders.md).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Order {
    /// Transaction id.
    pub transaction_id: u64,
    /// Exchange order number.
    pub order_no: u64,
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
    /// Status.
    pub status: i64,
    /// Side: `B` or `S`; 0 when absent.
    pub buy_sell: u8,
    /// Time, AcceptTime and WithdrawTime are server-local seconds: since the epoch for live orders (S: 1793873559 = 05.11.2026 10:12:39) or of the day for small values (O: 11 = 00:00:11).
    pub time: i32,
    /// Accept time.
    pub accept_time: i32,
    /// Withdraw time.
    pub withdraw_time: i32,
    /// Broker reference.
    pub broker_ref: String,
    /// Settle code.
    pub settle_code: String,
    /// Order value (W mask & 2)
    pub value: Decimal,
    /// Within pos.
    pub within_pos: bool,
    /// Balance.
    pub balance: i64,
    /// Price.
    pub price: Decimal,
    /// Quantity in lots.
    pub quantity: i64,
    /// Yield.
    pub r#yield: Decimal,
    /// Condition.
    pub condition: i64,
    /// Condition value.
    pub condition_value: Decimal,
    /// Valid after.
    pub valid_after: i32,
    /// Valid before.
    pub valid_before: i32,
    /// Hidden.
    pub hidden: i64,
    /// Result text of the server.
    pub result: String,
}

/// MoveOrder is the T19 moveorder request. The DLL validates transactionid, price and moveflag 0..3 (quantity for 1/2); the successful active-order scenario is I ({32} in the oracle, S payload only for already-cancelled transactions), so the Go client sends the S payload and lets the server reply.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MoveOrder {
    /// Transaction id.
    pub transaction_id: TransactionId,
    /// Price.
    pub price: Decimal,
    /// Move flag.
    pub move_flag: u8,
    /// Quantity in lots.
    pub quantity: i64,
}

/// The error of [`parse_decimal`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParseDecimalError {
    /// Human readable reason, worded as the Go client words it.
    pub message: String,
}

impl std::fmt::Display for ParseDecimalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ParseDecimalError {}

/// Go `strconv.Quote` (approximately: see the module comment).
pub(crate) fn go_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{b}' => out.push_str("\\v"),
            c if c == ' ' || (!c.is_control() && !c.is_whitespace()) => out.push(c),
            c if (c as u32) < 0x80 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) < 0x10000 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push('"');
    out
}

/// `strconv.ParseInt(s, 10, 64)` with Go's error text (`strconv.ParseInt: parsing "x": invalid
/// syntax` or `value out of range`).
pub(crate) fn go_parse_int(s: &str) -> Result<i64, String> {
    s.parse::<i64>().map_err(|e| {
        use std::num::IntErrorKind::{NegOverflow, PosOverflow};
        let why = match e.kind() {
            PosOverflow | NegOverflow => "value out of range",
            _ => "invalid syntax",
        };
        format!("strconv.ParseInt: parsing {}: {why}", go_quote(s))
    })
}

/// Parses a plain decimal command value (price/yield): the scale is the number
/// of fractional digits (100.00 -> units 10000, scale 2).
pub fn parse_decimal(text: &str) -> Result<Decimal, ParseDecimalError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ParseDecimalError {
            message: "empty decimal".to_owned(),
        });
    }
    let (neg, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    let whole = if whole.is_empty() { "0" } else { whole };
    let all = format!("{whole}{frac}");
    let units: i64 = go_parse_int(&all).map_err(|e| ParseDecimalError {
        message: format!("decimal {}: {e}", go_quote(text)),
    })?;
    let units = if neg { units.wrapping_neg() } else { units };
    Ok(Decimal::new(units, frac.len() as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_decimal_forms() {
        assert_eq!(parse_decimal("100.00").unwrap(), Decimal::new(10000, 2));
        assert_eq!(parse_decimal(" -0.5 ").unwrap(), Decimal::new(-5, 1));
        assert_eq!(parse_decimal(".25").unwrap(), Decimal::new(25, 2));
        assert_eq!(parse_decimal("7").unwrap(), Decimal::new(7, 0));
        assert_eq!(parse_decimal("").unwrap_err().to_string(), "empty decimal");
        assert!(parse_decimal("1.2.3").is_err());
        assert!(parse_decimal("abc").is_err());
    }
}
