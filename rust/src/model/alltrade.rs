//! Port of `native/model/alltrade.go`.

/// AllTrade is an R_ALLTRADE record (tag 0x08): one trade of the market feed subscribed with `<alltrades>`, as decoded from the wire. It is a plain record type: native/records decodes it into Trade.Raw, so consumers that need fields which `<alltrades>` does not emit (Field2, Text, ...) still have them. Prices are integers in units of 10^-decimals of the trade's board.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AllTrade {
    /// Session-local security id.
    pub sec_id: u16,
    /// Board number from RQ_STARTUP.
    pub board: u16,
    /// Exchange trade number.
    pub trade_no: i64,
    /// Seconds, server wall clock as Unix time; 0: not set.
    pub time: i64,
    /// In units of 10^-decimals of Board.
    pub price: i64,
    /// Quantity in lots.
    pub quantity: i64,
    /// Flags.
    pub flags: u16,
    /// 0 when absent.
    pub period: u8,
    /// 0 when absent.
    pub buy_sell: u8,
    /// Open int.
    pub open_int: i64,
    /// 1000 when absent.
    pub millis: u16,
    /// Field2.
    pub field2: i32,
    /// Field2 long.
    pub field2_long: i64,
    /// Field4.
    pub field4: i64,
    /// Text.
    pub text: String,
    /// Block20.
    pub block20: [i64; 4],
    /// Currency code.
    pub currency: String,
}

// AllTrade flag bits: optional fields of R_ALLTRADE, read in this order by
// FUN_1803bf700.
/// AllTrade flag bit `B`: `<period>` (O, N, C).
pub const ALL_TRADE_PERIOD: u16 = 0x0001;
/// AllTrade flag bit `L`, then `G` after `FIELD4` (not in `<alltrades>`).
pub const ALL_TRADE_FIELD2: u16 = 0x0002;
/// AllTrade flag bit `G` (not in `<alltrades>`).
pub const ALL_TRADE_FIELD4: u16 = 0x0004;
/// AllTrade flag bit `B`: `<buysell>` (B or S).
pub const ALL_TRADE_BUY_SELL: u16 = 0x0008;
/// AllTrade flag bit `Z12` (not in `<alltrades>`).
pub const ALL_TRADE_TEXT: u16 = 0x0010;
/// AllTrade flag bit `L L G G` (not in `<alltrades>`).
pub const ALL_TRADE_BLOCK20: u16 = 0x0020;
/// AllTrade flag bit `L`: `<openinterest>`.
pub const ALL_TRADE_OPEN_INTEREST: u16 = 0x0040;
/// AllTrade flag bit `Z4` (not in `<alltrades>`).
pub const ALL_TRADE_CURRENCY: u16 = 0x0080;
/// AllTrade flag bit `W`: milliseconds of `<time>`, 1000 when absent.
pub const ALL_TRADE_MILLIS: u16 = 0x0100;
