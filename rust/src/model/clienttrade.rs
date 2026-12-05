//! Port of `native/model/clienttrade.go`.

use super::Decimal;

/// ClientTrade is one `<trade>` of the client `<trades>` feed (PDF 4.11). The fields follow the oracle-confirmed R_TRD render (orders.md); the mask-selected values are not rendered here (I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ClientTrade {
    /// Session-local security id.
    pub sec_id: u16,
    /// Board code.
    pub board: String,
    /// Security code.
    pub sec_code: String,
    /// Exchange trade number.
    pub trade_no: u64,
    /// Exchange order number.
    pub order_no: u64,
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Broker reference.
    pub broker_ref: String,
    /// Settle code.
    pub settle_code: String,
    /// Trade type.
    pub trade_type: u8,
    /// Side: `B` or `S`; 0 when absent.
    pub buy_sell: u8,
    /// Seconds of day.
    pub time: i64,
    /// Price.
    pub price: Decimal,
    /// Value.
    pub value: Decimal,
    /// Commission (spelling follows the DLL).
    pub comission: Decimal,
    /// Quantity in lots.
    pub quantity: i64,
    /// Items in wire order.
    pub items: i64,
    /// Current pos.
    pub current_pos: i64,
    /// Yield.
    pub r#yield: Decimal,
    /// Accrued int.
    pub accrued_int: Decimal,
    /// Bypass.
    pub bypass: u8,
}
