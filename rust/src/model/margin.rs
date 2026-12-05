//! Port of `native/model/margin.go`.

use std::collections::BTreeMap;

use super::Decimal;

/// MaxBuySell is one `<security>` item of `<max_buy_sell[_tplus]>`: the identity comes from the session catalog, maxbuy/maxsell are printed as integers (margin.md, D/O). The empirical value formula is I (RE task-52): the DLL keeps the price/rate inputs in internal stores that RQ_MAIN does not expose.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MaxBuySell {
    /// Session-local security id.
    pub sec_id: u16,
    /// Market id.
    pub market: i64,
    /// Security code.
    pub sec_code: String,
    /// Max buy.
    pub max_buy: i64,
    /// Max sell.
    pub max_sell: i64,
}

/// SecPermissions is the `<cln_sec_permissions>` form. The permission mask source (FUN_18001a700) is not in the RQ_MAIN stores yet (margin.md, I): marketable is taken from R_SEC_MKT_PERMIT, the other rights/rates are I and stay false/0 until task-52/RE delivers the store.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SecPermissions {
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
    /// Board code.
    pub board: String,
    /// Tradeable.
    pub tradeable: bool,
    /// Marketable.
    pub marketable: bool,
    /// Longable.
    pub longable: bool,
    /// Shortable.
    pub shortable: bool,
    /// The first D branch (O): `regratelong=rate[2]`, `regrateshort=rate[1]` scaled by 100 and printed with 2 decimals; the alternative branch is I.
    pub reg_rate_long: Decimal,
    /// Reg rate short.
    pub reg_rate_short: Decimal,
    /// Risk rate long.
    pub risk_rate_long: Option<Decimal>,
    /// Reserate long.
    pub reserate_long: Option<Decimal>,
    /// Risk rate short.
    pub risk_rate_short: Option<Decimal>,
    /// Reserate short.
    pub reserate_short: Option<Decimal>,
}

/// MarketOrd is the `<marketord secid permit seccode/>` callback of R_SEC_MKT_PERMIT (0x0e): the DLL emits it for every record, without deduplication (O).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MarketOrd {
    /// Session-local security id.
    pub sec_id: u16,
    /// Permit.
    pub permit: bool,
    /// Security code.
    pub sec_code: String,
}

/// Leverage is the PDF 4.14 credit-mode config: DLL 6.47 has no `<leverage>` literal and delivers the RQ_INQUIRE_UT (152) XML config instead (margin.md, D); kept as a typed placeholder until that request is implemented (I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Leverage {}

/// SecRate is one R_SEC_RATE (0x0a) state/event: the price V in kopecks per unit (the lot value is V*lotsize; margin.md). It has no XML callback yet (I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SecRate {
    /// Session-local security id.
    pub sec_id: u16,
    /// Value.
    pub value: i64,
}

/// MarginRule is one level of a margin template (RQ_INQUIRE_UT): permissions and rates in percent as the template states them (S: SBER long="15.00").
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MarginRule {
    /// Tradeable.
    pub tradeable: bool,
    /// Longable.
    pub longable: bool,
    /// Shortable.
    pub shortable: bool,
    /// Marketable.
    pub marketable: bool,
    /// Long.
    pub long: Decimal,
    /// Short.
    pub short: Decimal,
    /// R long.
    pub r_long: Decimal,
    /// R short.
    pub r_short: Decimal,
}

/// MarginTemplate is the XML document of RQ_INQUIRE_UT (152) for one union category (S, production 2026-11-05). The DLL looks a security up in this order (D: FUN_18001a700): instrument (seccode, market), instrument class (letter, market), market, then the template itself.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MarginTemplate {
    /// Identifier.
    pub id: i64,
    /// Name.
    pub name: String,
    /// Default.
    pub default: MarginRule,
    /// Markets.
    pub markets: BTreeMap<i64, MarginRule>,
    /// Classes.
    pub classes: BTreeMap<MarginClassKey, MarginRule>,
    /// Instruments.
    pub instruments: BTreeMap<MarginInstrumentKey, MarginRule>,
}

/// Key of an instrument-class rule of a [`MarginTemplate`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MarginClassKey {
    /// Letter.
    pub letter: String,
    /// Market id.
    pub market: i64,
}

/// Key of an instrument rule of a [`MarginTemplate`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MarginInstrumentKey {
    /// Security code.
    pub sec_code: String,
    /// Market id.
    pub market: i64,
}

impl MarginTemplate {
    /// Returns the rule that applies to a security: the instrument rule, then
    /// the instrument class rule, then the market rule, then the default.
    pub fn rule(&self, sec_code: &str, class: &str, market: i64) -> &MarginRule {
        let ik = MarginInstrumentKey {
            sec_code: sec_code.to_owned(),
            market,
        };
        if let Some(r) = self.instruments.get(&ik) {
            return r;
        }
        let ck = MarginClassKey {
            letter: class.to_owned(),
            market,
        };
        if let Some(r) = self.classes.get(&ck) {
            return r;
        }
        if let Some(r) = self.markets.get(&market) {
            return r;
        }
        &self.default
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(units: i64) -> MarginRule {
        MarginRule {
            long: Decimal::new(units, 2),
            ..Default::default()
        }
    }

    #[test]
    fn margin_template_rule_order() {
        let mut t = MarginTemplate {
            default: rule(1),
            ..Default::default()
        };
        t.markets.insert(1, rule(2));
        t.classes.insert(
            MarginClassKey {
                letter: "A".into(),
                market: 1,
            },
            rule(3),
        );
        t.instruments.insert(
            MarginInstrumentKey {
                sec_code: "SBER".into(),
                market: 1,
            },
            rule(4),
        );
        assert_eq!(t.rule("SBER", "A", 1).long.units, 4);
        assert_eq!(t.rule("GAZP", "A", 1).long.units, 3);
        assert_eq!(t.rule("GAZP", "B", 1).long.units, 2);
        assert_eq!(t.rule("GAZP", "B", 2).long.units, 1);
    }
}
