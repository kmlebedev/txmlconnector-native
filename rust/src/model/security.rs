//! Port of `native/model/security.go`.

/// Security is the typed form of one `<security>` message: the R_SEC_NEW record with the fields the DLL derives from the RQ_STARTUP dictionaries. The XML representation stays in commands; the emitter is in xmlcompat.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Security {
    /// Session-local security id.
    pub sec_id: i64,
    /// Active.
    pub active: bool,
    /// Security code.
    pub sec_code: String,
    /// Instr class.
    pub instr_class: String,
    /// Board code.
    pub board: String,
    /// Market id.
    pub market: i64,
    /// Short name.
    pub short_name: String,
    /// Decimals.
    pub decimals: i64,
    /// Min step.
    pub min_step: f64,
    /// Lot size.
    pub lot_size: i64,
    /// Lot divider.
    pub lot_divider: i64,
    /// Point cost.
    pub point_cost: f64,
    /// Op mask.
    pub op_mask: SecurityOpMask,
    /// Sec type.
    pub sec_type: String,
    /// Windows time zone name of the security.
    pub sec_tz: String,
    /// 0 - none, 1 - OrderBook, 2 - Level2.
    pub quotes_type: i64,
    /// Mic.
    pub mic: String,
    /// Ticker.
    pub ticker: String,
    /// Currency code.
    pub currency: String,
    /// Currency id.
    pub currency_id: String,
}

/// SecurityOpMask is the order-permission set the DLL reports in `<opmask>`.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SecurityOpMask {
    /// Use credit.
    pub use_credit: bool,
    /// By market.
    pub by_market: bool,
    /// No split.
    pub no_split: bool,
    /// Fok.
    pub fok: bool,
    /// Ioc.
    pub ioc: bool,
    /// Imm or cancel.
    pub imm_or_cancel: bool,
    /// Cancel balance.
    pub cancel_balance: bool,
}

/// SecuritiesAdded reports the R_SEC_NEW records of one RQ_MAIN reply that arrived after Dial loaded the catalog. After a night restart the broker sends the catalog in sections, so whole boards can appear minutes into a session; a consumer that built its subscription from the catalog at Dial uses this event to subscribe to the late securities. Run delivers it first in the batch of its reply, the way the DLL emits `<securities>` first.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SecuritiesAdded {
    /// Items in wire order.
    pub items: Vec<Security>,
}
