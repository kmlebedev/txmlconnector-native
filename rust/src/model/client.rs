//! Port of `native/model/client.go`.

use super::Decimal;

/// ClientAccount is a `<client>` callback of the end of the load: one R_CLN_NEW record (tag 0x02). On the demo account the client code is TESTCLIEN.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ClientAccount {
    /// Client code, the DLL's `<client id>`.
    pub id: String,
    /// Spot, risk, leverage, margin_level or mct.
    pub r#type: String,
    /// RUB for the demo (currency id 1)
    pub currency: String,
    /// Z7 union of the record; empty on the demo.
    pub union: String,
    /// FORTS account: not recovered yet (R_CLN_NEW fields 4/8, task 20)
    pub forts_acc: String,
    /// The client market from the record.
    pub market: i64,
    /// Remove="true": update form is not recovered yet (R_CLN_NEW fields 4/8)
    pub removed: bool,
}

/// MoneyPosition is one `<money_position>` of the end-of-load `<positions>` batch. Task 7 implements only the money positions (symbol id 0xffff); paper and FORTS positions belong to task 20.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MoneyPosition {
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Currency code.
    pub currency: String,
    /// Market id.
    pub market: i64,
    /// Asset.
    pub asset: String,
    /// Short name.
    pub short_name: String,
    /// Rendered only with `<micex_registers>` (task 7: options)
    pub register: String,
    /// Saldo in.
    pub saldo_in: Decimal,
    /// Bought.
    pub bought: Decimal,
    /// Sold.
    pub sold: Decimal,
    /// Saldo.
    pub saldo: Decimal,
    /// Ord buy.
    pub ord_buy: Decimal,
    /// Ord buy cond.
    pub ord_buy_cond: Decimal,
    /// Commission (spelling follows the DLL).
    pub comission: Decimal,
}

/// Overnight is the session overnight flag from R_OVERNIGHT (tag 0x18): the DLL renders it as `<overnight status="true|false"/>` before every server_status.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Overnight {
    /// Status.
    pub status: bool,
}

/// Union is a `<union>` callback from R_UNION (tag 0x68). The live case is not captured (the demo union is empty), so the wire format is decompiler-backed only; the XML shape is inferred from the DLL string literal.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Union {
    /// Z20 name of the union.
    pub id: String,
    /// Set when the record is removed.
    pub removed: bool,
}
