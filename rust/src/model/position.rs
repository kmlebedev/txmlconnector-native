//! Port of `native/model/position.go`.

use super::Decimal;

/// SecPosition is one `<sec_position>` of the `<positions>` stream (PDF 4.12). The money fields are the register values of R_CLIENT_ASSET (O: position-sec).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SecPosition {
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Session-local security id.
    pub sec_id: u16,
    /// Market id.
    pub market: i64,
    /// Short name.
    pub short_name: String,
    /// Security code.
    pub sec_code: String,
    /// Saldo in.
    pub saldo_in: i64,
    /// Saldo min.
    pub saldo_min: i64,
    /// Bought.
    pub bought: i64,
    /// Sold.
    pub sold: i64,
    /// Saldo.
    pub saldo: i64,
    /// Ord buy.
    pub ord_buy: i64,
    /// Ord sell.
    pub ord_sell: i64,
}

/// FortsPosition is one `<forts_position>` of the RQ_CLIENT_HOLDINGS reply (O).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FortsPosition {
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Session-local security id.
    pub sec_id: u16,
    /// Security code.
    pub sec_code: String,
    /// Market id.
    pub market: i64,
    /// Start net.
    pub start_net: i64,
    /// Open buys.
    pub open_buys: i64,
    /// Open sells.
    pub open_sells: i64,
    /// Total net.
    pub total_net: i64,
    /// Today buy.
    pub today_buy: i64,
    /// Today sell.
    pub today_sell: i64,
    /// Opt margin.
    pub opt_margin: Decimal,
    /// Var margin.
    pub var_margin: Decimal,
    /// Expiration pos.
    pub expiration_pos: i64,
}

/// FortsMoney is the `<forts_money>` callback of the FORTS reply.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FortsMoney {
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Market id.
    pub market: i64,
    /// Short name.
    pub short_name: String,
    /// Blocked.
    pub blocked: Decimal,
    /// Var margin.
    pub var_margin: Decimal,
    /// Current.
    pub current: Decimal,
    /// Free.
    pub free: Decimal,
}

/// The remaining PDF 4.12 structs are modelled for the API but not rendered by the oracle fixtures yet (I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FortsCollaterals {
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Market id.
    pub market: i64,
}

/// A spot limit record of PDF 4.12; modelled for the API, not rendered by the oracle fixtures yet (I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SpotLimit {
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Market id.
    pub market: i64,
}
