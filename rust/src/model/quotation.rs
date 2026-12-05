//! Port of `native/model/quotation.go`.

use super::{Decimal, Symbol};

/// QuotationFields are the changed `<quotation>` fields of one R_QUOTATION event. Pointers: nil means the field was not in this update (PDF 4.7, only changed fields are sent). Prices are Decimal with the decimals of the security mode.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct QuotationFields {
    /// Fields confirmed on the demo wire (E07/r9, docs/protocol/alltrades.md).
    pub bid_depth: Option<i64>,
    /// Num bids.
    pub num_bids: Option<i64>,
    /// Offer depth.
    pub offer_depth: Option<i64>,
    /// Num offers.
    pub num_offers: Option<i64>,
    /// Bid depth t.
    pub bid_depth_t: Option<i64>,
    /// Offer depth t.
    pub offer_depth_t: Option<i64>,
    /// Bid.
    pub bid: Option<Decimal>,
    /// Offer.
    pub offer: Option<Decimal>,
    /// Num trades.
    pub num_trades: Option<i64>,
    /// Vol today.
    pub vol_today: Option<i64>,
    /// Open positions.
    pub open_positions: Option<i64>,
    /// Quantity in lots.
    pub quantity: Option<i64>,
    /// Time of the event.
    pub time: Option<String>,
    /// Last.
    pub last: Option<Decimal>,
    /// Change.
    pub change: Option<Decimal>,
    /// Price minus prev wa price.
    pub price_minus_prev_wa_price: Option<Decimal>,
    /// Val today.
    pub val_today: Option<Decimal>,
    /// Wa price.
    pub wa_price: Option<Decimal>,
    /// High bid.
    pub high_bid: Option<Decimal>,
    /// Low offer.
    pub low_offer: Option<Decimal>,
    /// High.
    pub high: Option<Decimal>,
    /// Low.
    pub low: Option<Decimal>,
    /// Open.
    pub open: Option<Decimal>,
    /// Close price.
    pub close_price: Option<Decimal>,
    /// Status.
    pub status: Option<String>,
    /// Trading status.
    pub trading_status: Option<String>,
    /// L current price.
    pub l_current_price: Option<Decimal>,
    /// Buy deposit.
    pub buy_deposit: Option<Decimal>,
    /// Sell deposit.
    pub sell_deposit: Option<Decimal>,
    /// The DLL renders point_cost from the security catalog at the start of the callback (FUN_1800f7b40); it is not carried by the R_QUOTATION record.
    pub point_cost: Option<Decimal>,
    /// PDF 4.7 fields not observed on the demo wire yet: the mask bits are not recovered, so they stay nil until task 12/RE-1 maps them.
    pub accrued_int_value: Option<Decimal>,
    /// Delta positions.
    pub delta_positions: Option<i64>,
    /// Yield.
    pub r#yield: Option<Decimal>,
    /// Yield at wa price.
    pub yield_at_wa_price: Option<Decimal>,
    /// Market price today.
    pub market_price_today: Option<Decimal>,
    /// Close yield.
    pub close_yield: Option<Decimal>,
    /// Volatility.
    pub volatility: Option<Decimal>,
    /// Theoretical price.
    pub theoretical_price: Option<Decimal>,
    /// Bgo buy.
    pub bgo_buy: Option<Decimal>,
}

/// Quotation is one `<quotation>` callback: the changed fields of one security on one board. The board is part of the identity because the same security can have different price decimals in different modes (HYDR TQBR 4 vs MCT 2).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Quotation {
    /// Security identity (board and code).
    pub symbol: Symbol,
    /// Session-local security id.
    pub sec_id: u16,
    /// Board code.
    pub board: String,
    /// Fields.
    pub fields: QuotationFields,
}
