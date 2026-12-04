//! Port of `native/model/secinfo.go`.

use super::{Decimal, Symbol, Timestamp};

/// SecInfoUpdate is one `<sec_info_upd>` callback: the changed R_SEC_PARAM (0x5e) fields of a security. Pointers follow PDF 4.22: only the fields changed by this record are present.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SecInfoUpdate {
    /// Security identity (board and code).
    pub symbol: Symbol,
    /// Session-local security id.
    pub sec_id: u16,
    /// Market id.
    pub market: i64,
    /// Kind is the security type from the catalog (4 futures, 5 options): the DLL selects the FUT or OPT form of the callback with it.
    pub kind: u8,
    /// FUT form.
    pub buy_deposit: Option<Decimal>,
    /// Sell deposit.
    pub sell_deposit: Option<Decimal>,
    /// Min price.
    pub min_price: Option<Decimal>,
    /// Max price.
    pub max_price: Option<Decimal>,
    /// OPT form.
    pub bgo_c: Option<Decimal>,
    /// Bgo nc.
    pub bgo_nc: Option<Decimal>,
    /// Bgo buy.
    pub bgo_buy: Option<Decimal>,
    /// Both forms.
    pub point_cost: Option<Decimal>,
}

/// SecInfo is one `<sec_info>` callback (PDF 4.21): the catalog data of a security plus the RQ_SEC_SPEC cache. Pointers: the field is present/known; the DLL skips empty and zero fields when rendering.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SecInfo {
    /// Security identity (board and code).
    pub symbol: Symbol,
    /// Session-local security id.
    pub sec_id: u16,
    /// Catalog identity.
    pub sec_name: String,
    /// Security code.
    pub sec_code: String,
    /// Market id.
    pub market: i64,
    /// P name.
    pub p_name: String,
    /// Spec fields (RQ_SEC_SPEC, table in docs/protocol/dictionaries.md).
    pub mat_date: Option<Timestamp>,
    /// Clearing price.
    pub clearing_price: Option<Decimal>,
    /// Min price.
    pub min_price: Option<Decimal>,
    /// Max price.
    pub max_price: Option<Decimal>,
    /// Buy deposit.
    pub buy_deposit: Option<Decimal>,
    /// Sell deposit.
    pub sell_deposit: Option<Decimal>,
    /// Bgo c.
    pub bgo_c: Option<Decimal>,
    /// Bgo nc.
    pub bgo_nc: Option<Decimal>,
    /// Bgo buy.
    pub bgo_buy: Option<Decimal>,
    /// Coupon value.
    pub coupon_value: Option<Decimal>,
    /// Coupon date.
    pub coupon_date: Option<Timestamp>,
    /// Coupon period.
    pub coupon_period: Option<i64>,
    /// Face value.
    pub face_value: Option<Decimal>,
    /// Put call.
    pub put_call: Option<String>,
    /// Opt type.
    pub opt_type: Option<String>,
    /// Accrued int.
    pub accrued_int: Option<Decimal>,
    /// Point cost.
    pub point_cost: Option<Decimal>,
    /// Lot volume.
    pub lot_volume: Option<i64>,
    /// Isin.
    pub isin: String,
    /// Reg number.
    pub reg_number: String,
    /// Buyback price.
    pub buyback_price: Option<Decimal>,
    /// Buyback date.
    pub buyback_date: Option<Timestamp>,
    /// Currency id.
    pub currency_id: String,
}
