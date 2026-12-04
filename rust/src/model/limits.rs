//! Port of `native/model/limits.go`.

use super::Decimal;

/// ClientLimits is the `<clientlimits>` data of RQ_CLIENT_LIMITS (PDF 4.13, limits.md). Money fields are stored with Scale 2 (the DLL divides by 100), coverage is the raw W value, liquidity_c has Scale 5.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ClientLimits {
    /// Client id.
    pub client_id: u64,
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Cbp limit.
    pub cbp_limit: Decimal,
    /// Cbpl used.
    pub cbpl_used: Decimal,
    /// Cbpl planned.
    pub cbpl_planned: Decimal,
    /// Fob var margin.
    pub fob_var_margin: Decimal,
    /// Coverage.
    pub coverage: u16,
    /// Liquidity c.
    pub liquidity_c: Decimal,
    /// Profit.
    pub profit: Decimal,
    /// Money current.
    pub money_current: Decimal,
    /// Money reserve.
    pub money_reserve: Decimal,
    /// Money free.
    pub money_free: Decimal,
    /// Options premium.
    pub options_premium: Decimal,
    /// Exchange fee.
    pub exchange_fee: Decimal,
    /// Forts var margin.
    pub forts_var_margin: Decimal,
    /// Var margin.
    pub var_margin: Decimal,
    /// Pcl margin.
    pub pcl_margin: Decimal,
    /// Options vm.
    pub options_vm: Decimal,
    /// Spot buy limit.
    pub spot_buy_limit: Decimal,
    /// Used spot buy limit.
    pub used_spot_buy_limit: Decimal,
    /// Collat current.
    pub collat_current: Decimal,
    /// Collat blocked.
    pub collat_blocked: Decimal,
    /// Collat free.
    pub collat_free: Decimal,
}

/// UnitedLimits is the `<united_limits>` callback (D, limits.md; no oracle case).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UnitedLimits {
    /// Union code.
    pub union: String,
    /// Open equity.
    pub open_equity: Decimal,
    /// Equity.
    pub equity: Decimal,
    /// Requirements.
    pub requirements: Decimal,
    /// Free.
    pub free: Decimal,
    /// Vm.
    pub vm: Decimal,
    /// Fin res.
    pub fin_res: Decimal,
    /// Go.
    pub go: Decimal,
}
