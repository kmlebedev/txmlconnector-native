//! Port of `native/client_margin.go`: the T23 commands (`get_max_buy_sell*`,
//! `get_cln_sec_permissions`) as a LOCAL render: no request is sent (margin.md, D/O).
//!
//! maxbuy/maxsell follow the RE task-52 formula: a price P per security comes from R_SEC_RATE
//! (0x0a, price V in kopecks per unit; lot value V*lotsize), money R_CLIENT_ASSET open_balance
//! and the positions from the security R_CLIENT_ASSET open_balance / lot size. The default rate
//! is the demo 0.1428 (I: per-client rates and the P initializer are not recovered yet).
//!
//! The methods are synchronous: Go takes a context only to ignore it, and nothing here waits.

use std::collections::HashMap;

use super::{Client, security_of};
use crate::model::{ClientAccount, MarginTemplate, MaxBuySell, SecPermissions, Symbol};
use crate::{Error, Result};

/// The default credit rate R of the task-52 formula (demo O).
const MARGIN_RATE: f64 = 0.1428;

fn invalid(text: impl Into<String>) -> Error {
    Error::InvalidArgument(text.into())
}

/// The DLL text of a security that is not in the catalog.
fn instrument_not_found(symbol: &Symbol) -> Error {
    invalid(format!(
        "Инструмент не найден ('seccode'={}, 'board='{})",
        symbol.sec_code, symbol.board
    ))
}

/// Reports a cross position with a non-zero balance and no known R_SEC_RATE (Go
/// `crossUnknownRateLocked`); such a cross term would silently be zero and inflate the
/// short/long result. `positions` are (secid, open balance in units) of one client.
fn cross_unknown_rate(
    positions: &[(u16, i64)],
    rates: &HashMap<u16, i64>,
    self_id: u16,
) -> Option<u16> {
    positions
        .iter()
        .find(|(sym, saldo_in)| {
            *sym != self_id && *saldo_in != 0 && rates.get(sym).copied().unwrap_or(0) <= 0
        })
        .map(|(sym, _)| *sym)
}

/// One cross-security position of the formula.
struct MarginOther {
    /// open_balance in units (G).
    position: f64,
    /// V in kopecks.
    value: f64,
    lot_size: f64,
}

/// The exact task-52 formula (margin.md, D+O):
///
/// ```text
/// lot_value_i = V_i * lotsize_i
/// lots_i      = pos_i / lotsize_i
/// q0          = money_units / (R*self_lot_value)
/// cross       = sum over others lots_i*lot_value_i*(1-R)/(R*self_lot_value)
/// maxbuy      = trunc(q0+cross+lots_self*(1-R)/R)
/// maxsell     = trunc(q0+cross+lots_self*(1+R)/R)
/// ```
///
/// The short branch (O): when the sell expression is negative, maxsell=0 and
/// maxbuy=|pos_self| (in G units; lotsize!=1 is I). R is the demo long rate 0.1428; the
/// store/record that supplies R is not recovered yet (I).
fn max_buy_sell_formula(
    money_units: f64,
    self_pos: f64,
    self_value: f64,
    self_lot_size: f64,
    others: &[MarginOther],
) -> (i64, i64) {
    let self_lot_value = self_value * self_lot_size;
    if self_lot_value <= 0.0 || self_lot_size <= 0.0 {
        return (0, 0);
    }
    let lots_self = self_pos / self_lot_size;
    let q0 = money_units / (MARGIN_RATE * self_lot_value);
    let mut cross = 0.0;
    for other in others {
        if other.value <= 0.0 || other.lot_size <= 0.0 {
            continue;
        }
        let lot_value = other.value * other.lot_size;
        let lots = other.position / other.lot_size;
        cross += lots * lot_value * (1.0 - MARGIN_RATE) / (MARGIN_RATE * self_lot_value);
    }
    let t = q0 + cross;
    let buy = t + lots_self * (1.0 - MARGIN_RATE) / MARGIN_RATE;
    let sell = t + lots_self * (1.0 + MARGIN_RATE) / MARGIN_RATE;
    if sell < 0.0 {
        // O: short branch - maxsell 0, maxbuy=|pos_self| in G units.
        return (self_pos.abs().trunc() as i64, 0);
    }
    (buy.trunc() as i64, sell.trunc() as i64)
}

impl Client {
    /// Resolves the catalog identity and computes the two values from the loaded stores
    /// (Go `marginRows`). `zero` is the MCT behavior of get_max_buy_sell (O).
    fn margin_rows(&self, raw_id: i64, zero: bool, symbols: &[Symbol]) -> Result<Vec<MaxBuySell>> {
        let s = self.lock();
        let Some(catalog) = s.catalog.as_ref() else {
            return Err(Error::NotConnected);
        };
        let lot_size = |sec_id: u16| -> f64 {
            if let Some(sec) = catalog.security(sec_id) {
                for pit in &sec.pits {
                    if (pit.default || sec.pits.len() == 1) && pit.lot_size > 0 {
                        return f64::from(pit.lot_size);
                    }
                }
            }
            1.0
        };
        let rates = &s.events.margin_rates;
        let rate = |sec_id: u16| -> f64 {
            match rates.get(&sec_id) {
                Some(&v) if v > 0 => v as f64,
                _ => 0.0,
            }
        };
        // open_balance in kopecks.
        let money_units = s
            .accounts
            .money_open_balance_units(raw_id)
            .map_or(0.0, |v| v as f64);
        let positions = s.accounts.sec_position_balances(raw_id);
        let mut rows = Vec::with_capacity(symbols.len());
        for symbol in symbols {
            let Some((sec, _)) = catalog.lookup(&symbol.board, &symbol.sec_code) else {
                return Err(instrument_not_found(symbol));
            };
            let mut row = MaxBuySell {
                sec_id: sec.sec_id,
                market: i64::from(sec.market),
                sec_code: sec.sec_code.clone(),
                ..Default::default()
            };
            if !zero {
                if rate(sec.sec_id) <= 0.0 {
                    return Err(invalid(format!(
                        "rate is not known for secid {} (I)",
                        sec.sec_id
                    )));
                }
                let self_pos = positions
                    .iter()
                    .find(|(sym, _)| *sym == sec.sec_id)
                    .map_or(0.0, |(_, saldo_in)| *saldo_in as f64);
                if let Some(bad) = cross_unknown_rate(&positions, rates, sec.sec_id) {
                    return Err(invalid(format!("rate is not known for secid {bad} (I)")));
                }
                let others: Vec<MarginOther> = positions
                    .iter()
                    .filter(|(sym, _)| *sym != sec.sec_id)
                    .map(|&(sym, saldo_in)| MarginOther {
                        position: saldo_in as f64,
                        value: rate(sym),
                        lot_size: lot_size(sym),
                    })
                    .collect();
                (row.max_buy, row.max_sell) = max_buy_sell_formula(
                    money_units,
                    self_pos,
                    rate(sec.sec_id),
                    lot_size(sec.sec_id),
                    &others,
                );
            }
            rows.push(row);
        }
        Ok(rows)
    }

    /// Runs get_max_buy_sell_tplus (local render, margin.md). The DLL texts of its refusals are
    /// the error messages; an MCT client is refused.
    pub fn max_buy_sell_tplus(&self, client: &str, symbols: &[Symbol]) -> Result<Vec<MaxBuySell>> {
        if client.is_empty() {
            return Err(invalid("Client not specified."));
        }
        let Some((account, raw_id)) = self.lock().accounts.account_by_code(client) else {
            return Err(invalid("Wrong client specifited."));
        };
        if account.r#type == "mct" {
            return Err(invalid(
                "Данная команда не может быть выполнена для MCT клиента",
            ));
        }
        self.margin_rows(raw_id, false, symbols)
    }

    /// Runs get_max_buy_sell by client code or, when it is empty, by union (local render,
    /// margin.md). An MCT client is accepted and renders zero values (O).
    pub fn max_buy_sell(
        &self,
        client: &str,
        union: &str,
        symbols: &[Symbol],
    ) -> Result<Vec<MaxBuySell>> {
        if client.is_empty() && union.is_empty() {
            return Err(invalid(
                "Parameters \"union\" and \"client\" should not be empty",
            ));
        }
        let found = {
            let s = self.lock();
            if !client.is_empty() {
                s.accounts
                    .account_by_code(client)
                    .ok_or_else(|| invalid("{8} Неверное значение параметра 'szClient'."))?
            } else {
                s.accounts
                    .account_by_union(union)
                    .ok_or_else(|| invalid("{8} Неверное значение параметра 'szUnion'."))?
            }
        };
        let (account, raw_id) = found;
        self.margin_rows(raw_id, account.r#type == "mct", symbols)
    }

    /// Runs get_cln_sec_permissions for a client code (local render, margin.md). With the
    /// RQ_INQUIRE_UT margin template of the client's union category it answers in the DLL risk
    /// form (S, production); without one the tradeable/longable/shortable rights and the rates
    /// are the honest I fallback (false, 0.00) and `marketable` is the R_SEC_MKT_PERMIT flag of
    /// the catalog security.
    pub fn client_sec_permissions(&self, client: &str, sym: Symbol) -> Result<SecPermissions> {
        let Some((account, _)) = self.lock().accounts.account_by_code(client) else {
            return Err(invalid("Неизвестный код клиента"));
        };
        self.sec_permissions_of(&account, &sym)
    }

    /// Runs get_cln_sec_permissions for a union: resolves it to its first account and renders
    /// the permissions form (the command accepts client and/or union).
    pub fn client_sec_permissions_union(&self, union: &str, sym: Symbol) -> Result<SecPermissions> {
        let Some((account, _)) = self.lock().accounts.account_by_union(union) else {
            return Err(invalid("Неизвестный код юниона"));
        };
        let mut perm = self.client_sec_permissions(&account.id, sym)?;
        perm.union = union.to_owned();
        Ok(perm)
    }

    fn sec_permissions_of(&self, account: &ClientAccount, sym: &Symbol) -> Result<SecPermissions> {
        let s = self.lock();
        let Some(catalog) = s.catalog.as_ref() else {
            return Err(Error::NotConnected);
        };
        let Some((sec, board)) = catalog.lookup(&sym.board, &sym.sec_code) else {
            return Err(instrument_not_found(sym));
        };
        // The DLL prints only the client attribute for a <client> request (S).
        let mut perm = SecPermissions {
            client: account.id.clone(),
            sec_id: sec.sec_id,
            sec_code: sec.sec_code.clone(),
            market: i64::from(sec.market),
            board: board.code.clone(),
            ..Default::default()
        };
        if let Some(t) = margin_template(&s, &account.union) {
            // RQ_INQUIRE_UT template (S, production): instrument -> class -> market ->
            // template (D: FUN_18001a700), rendered in the risk form.
            let class = security_of(catalog.startup(), sec).instr_class;
            let r = t.rule(&sec.sec_code, &class, i64::from(sec.market));
            perm.tradeable = r.tradeable;
            perm.longable = r.longable;
            perm.shortable = r.shortable;
            perm.marketable = r.marketable;
            perm.risk_rate_long = Some(r.long);
            perm.reserate_long = Some(r.r_long);
            perm.risk_rate_short = Some(r.short);
            perm.reserate_short = Some(r.r_short);
            return Ok(perm);
        }
        perm.marketable = sec.flags & 4 != 0;
        // I: without a template (demo) the DLL's default rights and rates (FUN_18001a700 step
        // 7) are not reproduced.
        perm.reg_rate_long = crate::model::Decimal::new(0, 2);
        perm.reg_rate_short = crate::model::Decimal::new(0, 2);
        Ok(perm)
    }
}

/// The template of a union's category. With no union category it falls back to the only loaded
/// template (I: how the DLL maps such a client is not recovered; production has one union).
/// Go `marginTemplateLocked`.
fn margin_template<'a>(s: &'a super::State, union: &str) -> Option<&'a MarginTemplate> {
    if let Some(cat) = s.accounts.union_categories.get(union) {
        return s.margin_templates.get(cat);
    }
    if s.margin_templates.len() == 1 {
        return s.margin_templates.values().next();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::{TAG_SEC_RATE, parse_sec_rate, records};
    use crate::testutil::fixture;

    struct Point {
        name: &'static str,
        money: f64,
        pos: f64,
        value: f64,
        lot_size: f64,
        buy: i64,
        sell: i64,
    }

    fn p(
        name: &'static str,
        money: f64,
        pos: f64,
        value: f64,
        lot_size: f64,
        buy: i64,
        sell: i64,
    ) -> Point {
        Point {
            name,
            money,
            pos,
            value,
            lot_size,
            buy,
            sell,
        }
    }

    /// Pins the exact task-52 formula against the O tables of margin.md (money sweep, position
    /// sweep incl. the short branch, V injection and the GAZP cross position; V(SBER)=29146,
    /// R=0.1428).
    #[test]
    fn max_buy_sell_formula_points() {
        let money_sweep = [
            p("money0", 0.0, 0.0, 29146.0, 1.0, 0, 0),
            p("money100k", 10_000_000.0, 0.0, 29146.0, 1.0, 2402, 2402),
            p("money200k", 20_000_000.0, 0.0, 29146.0, 1.0, 4805, 4805),
            p("money300k", 30_000_000.0, 0.0, 29146.0, 1.0, 7207, 7207),
            p("money400k", 40_000_000.0, 0.0, 29146.0, 1.0, 9610, 9610),
            p("money450k", 45_000_000.0, 0.0, 29146.0, 1.0, 10811, 10811),
            p("money600k", 60_000_000.0, 0.0, 29146.0, 1.0, 14415, 14415),
            p("money900k", 90_000_000.0, 0.0, 29146.0, 1.0, 21623, 21623),
            p("money1200k", 120_000_000.0, 0.0, 29146.0, 1.0, 28831, 28831),
        ];
        let m = 30_000_000.0;
        let pos_sweep = [
            p("pos1000", m, 1000.0, 29146.0, 1.0, 13210, 15210),
            p("pos2000", m, 2000.0, 29146.0, 1.0, 19213, 23213),
            p("pos3000", m, 3000.0, 29146.0, 1.0, 25216, 31216),
            p("pos0", m, 0.0, 29146.0, 1.0, 7207, 7207),
            p("pos-100", m, -100.0, 29146.0, 1.0, 6607, 6407),
            p("pos-500", m, -500.0, 29146.0, 1.0, 4206, 3206),
            p("pos-900", m, -900.0, 29146.0, 1.0, 1805, 5),
            p("pos-950_short", m, -950.0, 29146.0, 1.0, 950, 0),
            p("pos-1000_short", m, -1000.0, 29146.0, 1.0, 1000, 0),
            p("pos-2000_short", m, -2000.0, 29146.0, 1.0, 2000, 0),
            p("pos-5000_short", m, -5000.0, 29146.0, 1.0, 5000, 0),
        ];
        let v_sweep = [
            p("v2500", m, 0.0, 2500.0, 1.0, 84033, 84033),
            p("v5000", m, 0.0, 5000.0, 1.0, 42016, 42016),
            p("v10000_pos1000", m, 1000.0, 10000.0, 1.0, 27011, 29011),
            // GAZP query: lot size 10, V=14041 -> q0=1496.4, own 600.3/800.3.
            p("gazp_lot10", m, 1000.0, 14041.0, 10.0, 2096, 2296),
        ];
        for tc in money_sweep.iter().chain(&pos_sweep).chain(&v_sweep) {
            let (buy, sell) = max_buy_sell_formula(tc.money, tc.pos, tc.value, tc.lot_size, &[]);
            assert_eq!((buy, sell), (tc.buy, tc.sell), "{}", tc.name);
        }
        // Cross position: GAZP pos 1000 (lot size 10) contributes to BOTH T terms
        // (formula T=q0+cross) -> SBER 9518/9518 with V=11216.6; margin.md's DLL cross column
        // shows +2309 (9516), the exact V of that replay point is not stored (I) - the formula
        // point here is the model value.
        let (buy, sell) = max_buy_sell_formula(
            30_000_000.0,
            0.0,
            29146.0,
            1.0,
            &[MarginOther {
                position: 1000.0,
                value: 11216.6,
                lot_size: 10.0,
            }],
        );
        assert_eq!((buy, sell), (9518, 9518), "cross position");
    }

    /// The self-contained O fixture carries the 0x0a R_SEC_RATE record (P=29146).
    #[test]
    fn margin_snapshot_includes_rate() {
        let (recs, err) = records(&fixture("records/testdata/margin-inject.hex"));
        assert!(err.is_none(), "{err:?}");
        let rates: Vec<_> = recs.iter().filter(|r| r.tag == TAG_SEC_RATE).collect();
        assert_eq!(
            rates.len(),
            1,
            "margin-inject.hex has no R_SEC_RATE 0x0a record"
        );
        let rate = parse_sec_rate(&rates[0].body).unwrap();
        assert_eq!((rate.sec_id, rate.value), (26, 29146));
    }

    /// A non-zero cross position without R_SEC_RATE is an explicit failure (a zero cross term
    /// would inflate the result).
    #[test]
    fn cross_unknown_rate_fails() {
        let positions = [(27u16, 10i64)];
        let mut rates = HashMap::new();
        assert_eq!(cross_unknown_rate(&positions, &rates, 26), Some(27));
        rates.insert(27, 100);
        assert_eq!(cross_unknown_rate(&positions, &rates, 26), None);
        // A non-positive price is as unknown as none.
        rates.insert(27, 0);
        assert_eq!(cross_unknown_rate(&positions, &rates, 26), Some(27));
        // The security itself and flat positions are not cross terms.
        assert_eq!(cross_unknown_rate(&positions, &rates, 27), None);
        assert_eq!(cross_unknown_rate(&[(27, 0)], &rates, 26), None);
    }
}
