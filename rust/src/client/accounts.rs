//! Port of `native/client_accounts.go`: the end-of-load records R_CLN_NEW (0x02), R_CLIENT_ASSET
//! (0x3b), R_OVERNIGHT (0x18) and R_UNION (0x68). The records 0x62/0x67/0x69 are state-only and
//! have no events.

use std::collections::HashMap;

use crate::model::{ClientAccount, Decimal, Event, MoneyPosition, Overnight, SecPosition, Union};
use crate::records::{
    Catalog, ClientAsset, ClientNew, RecordsError, client_type_name, currency_name,
    parse_client_asset, parse_client_new, parse_overnight, parse_union_category,
};

/// The money asset id of R_CLIENT_ASSET.
const MONEY_ASSET: u16 = 0xffff;

/// The client store entry: the typed account plus the raw record the position rendering needs
/// (market, union).
#[derive(Clone, Debug)]
struct AccountState {
    account: ClientAccount,
    raw: ClientNew,
}

/// The stored money position (paper positions have their own map).
#[derive(Clone, Debug, Default)]
struct PositionState {
    reg: u8,
    pos: MoneyPosition,
}

/// A client and a security (0xffff is the money asset).
type PositionKey = (i64, u16);

/// The end-of-load state of the session (Go `Client.accounts` and its neighbours).
#[derive(Debug, Default)]
pub(crate) struct Accounts {
    accounts: HashMap<i64, AccountState>,
    account_order: Vec<i64>,
    positions: HashMap<PositionKey, PositionState>,
    position_order: Vec<PositionKey>,
    sec_positions: HashMap<PositionKey, SecPosition>,
    sec_position_order: Vec<PositionKey>,
    unions: Vec<Union>,
    overnight: Overnight,
    /// Union name to its margin template category (R_UNION `unicat`).
    pub(crate) union_categories: HashMap<String, u8>,
}

/// Converts a wire money value to the DLL money scale (2): the Decimal printer then keeps at
/// least one decimal digit (300000.0). This is the demo limit: the money scale for other assets
/// is not recovered (I).
fn money_decimal(units: i64) -> Decimal {
    Decimal::new(units, 2)
}

/// The `<asset>`/`<shortname>` pair of a money position. Only the demo case is confirmed (RUR
/// to FOND_MICEX); the DLL asset enum and the client market role are not recovered, so other
/// currencies render empty (I).
fn money_asset_info(currency: &str) -> (&'static str, &'static str) {
    if currency == "RUR" {
        ("FOND_MICEX", "Деньги КЦБ ММВБ (RUR)")
    } else {
        ("", "")
    }
}

/// The micex register name by reg code (only T0 is confirmed).
fn register_name(reg: u8) -> &'static str {
    if reg == 1 { "T0" } else { "" }
}

/// Go `records.SecPositionFromAsset`: the paper position of an R_CLIENT_ASSET record.
fn sec_position_from_asset(
    asset: &ClientAsset,
    client: &str,
    union: &str,
    sec: Option<&crate::records::SecNew>,
) -> SecPosition {
    let mut pos = SecPosition {
        client: client.to_owned(),
        union: union.to_owned(),
        sec_id: asset.sym_id,
        sec_code: sec.map(|s| s.sec_code.clone()).unwrap_or_default(),
        short_name: sec.map(|s| s.short_name.clone()).unwrap_or_default(),
        market: sec.map_or(0, |s| i64::from(s.market)),
        ..Default::default()
    };
    for reg in &asset.regs {
        pos.saldo_in = pos.saldo_in.wrapping_add(reg.open_balance);
        pos.bought = pos.bought.wrapping_add(reg.bought);
        pos.sold = pos.sold.wrapping_add(reg.sold);
    }
    pos.saldo = pos.saldo_in.wrapping_add(pos.bought).wrapping_sub(pos.sold);
    pos
}

fn rec_err(e: RecordsError) -> crate::Error {
    crate::Error::Protocol(e.to_string())
}

impl Accounts {
    /// Clears everything a new session replaces (Go `resetAccountsLocked`): the client store,
    /// the positions, the unions and the overnight flag. The union categories are kept, as in
    /// Go (R_UNION of the new session overwrites them).
    pub(crate) fn reset(&mut self) {
        let union_categories = std::mem::take(&mut self.union_categories);
        *self = Accounts {
            union_categories,
            ..Accounts::default()
        };
    }

    /// Whether no client record has been stored yet (Go `len(c.accounts) == 0`).
    pub(crate) fn is_empty(&self) -> bool {
        self.accounts.is_empty()
    }

    /// The client code and union of a numeric client id.
    pub(crate) fn client_by_id(&self, id: i64) -> Option<(&str, &str)> {
        self.accounts
            .get(&id)
            .map(|s| (s.account.id.as_str(), s.account.union.as_str()))
    }

    /// The numeric client id of a client code (or, for an empty code, of a union): the id the
    /// order payloads carry (Go `clientNumericIDLocked`).
    pub(crate) fn numeric_id(&self, client: &str, union: &str) -> Option<i64> {
        self.account_order.iter().find_map(|id| {
            let state = self.accounts.get(id)?;
            let by_code = !client.is_empty() && state.raw.code == client;
            let by_union = client.is_empty() && !union.is_empty() && state.raw.union == union;
            (by_code || by_union).then_some(state.raw.id)
        })
    }

    /// The stored account of a client code that is not removed, with its numeric id (Go
    /// `accountByCode`).
    pub(crate) fn account_by_code(&self, code: &str) -> Option<(ClientAccount, i64)> {
        self.account_order.iter().find_map(|id| {
            let state = self.accounts.get(id)?;
            (state.account.id == code && !state.account.removed)
                .then(|| (state.account.clone(), *id))
        })
    }

    /// The first stored account of a union that is not removed, with its numeric id (Go
    /// `accountByUnion`).
    pub(crate) fn account_by_union(&self, union: &str) -> Option<(ClientAccount, i64)> {
        self.account_order.iter().find_map(|id| {
            let state = self.accounts.get(id)?;
            (state.account.union == union && !state.account.removed)
                .then(|| (state.account.clone(), *id))
        })
    }

    /// The open balance of the money position of a client in the wire units (kopecks), when the
    /// position is stored.
    pub(crate) fn money_open_balance_units(&self, client_id: i64) -> Option<i64> {
        self.positions
            .get(&(client_id, MONEY_ASSET))
            .map(|state| state.pos.saldo_in.units)
    }

    /// The paper positions of a client as (secid, open balance in units), in arrival order.
    pub(crate) fn sec_position_balances(&self, client_id: i64) -> Vec<(u16, i64)> {
        self.sec_position_order
            .iter()
            .filter(|(client, _)| *client == client_id)
            .filter_map(|key| self.sec_positions.get(key).map(|p| (key.1, p.saldo_in)))
            .collect()
    }

    /// R_CLN_NEW.
    pub(crate) fn decode_client_new(&mut self, body: &[u8]) -> crate::Result<Vec<Event>> {
        let raw = parse_client_new(body).map_err(rec_err)?;
        let account = ClientAccount {
            id: raw.code.clone(),
            r#type: client_type_name(raw.r#type).unwrap_or("").to_owned(),
            currency: currency_name(raw.currency_id).to_owned(),
            union: raw.union.clone(),
            market: i64::from(raw.market),
            ..Default::default()
        };
        if !self.accounts.contains_key(&raw.id) {
            self.account_order.push(raw.id);
        }
        self.accounts.insert(
            raw.id,
            AccountState {
                account: account.clone(),
                raw,
            },
        );
        // The orders that waited for this client are flushed by `State::decode`.
        Ok(vec![Event::ClientAccount(account)])
    }

    /// R_CLIENT_ASSET. `catalog` resolves the security of a paper position.
    pub(crate) fn decode_client_asset(
        &mut self,
        body: &[u8],
        catalog: Option<&Catalog>,
    ) -> crate::Result<Vec<Event>> {
        let raw = parse_client_asset(body).map_err(rec_err)?;
        let key = (raw.client_id, raw.sym_id);
        if raw.sym_id != MONEY_ASSET {
            // Paper position: the <sec_position> stream callback (O: position-sec).
            let client_code = self
                .account_order
                .iter()
                .filter_map(|id| self.accounts.get(id))
                .find(|state| state.raw.id == raw.client_id)
                .map(|state| state.account.id.clone())
                .unwrap_or_default();
            if client_code.is_empty() {
                return Ok(Vec::new());
            }
            let sec = catalog.and_then(|c| c.security(raw.sym_id));
            let pos = sec_position_from_asset(&raw, &client_code, "", sec);
            if !self.sec_positions.contains_key(&key) {
                self.sec_position_order.push(key);
            }
            self.sec_positions.insert(key, pos.clone());
            return Ok(vec![Event::SecPosition(pos)]);
        }
        if !self.positions.contains_key(&key) {
            self.position_order.push(key);
        }
        let state = self.positions.entry(key).or_default();
        if let Some(account) = self.accounts.get(&raw.client_id) {
            state.pos.client = account.account.id.clone();
            state.pos.union = account.account.union.clone();
            state.pos.market = account.account.market;
        }
        // The multi-register aggregation (sums, first reg, last currency) is inferred from the
        // demo one-register record and is not confirmed for several registers (I).
        let (mut open, mut bought, mut sold, mut commission) = (0i64, 0i64, 0i64, 0i64);
        let mut currency = String::new();
        for reg in &raw.regs {
            if state.reg == 0 {
                state.reg = reg.reg;
            }
            open = open.wrapping_add(reg.open_balance);
            bought = bought.wrapping_add(reg.bought);
            sold = sold.wrapping_add(reg.sold);
            commission = commission.wrapping_add(reg.commission);
            if !reg.currency.is_empty() {
                currency = reg.currency.clone();
            }
        }
        let (asset, short_name) = money_asset_info(&currency);
        let pos = &mut state.pos;
        pos.currency = currency;
        pos.saldo_in = money_decimal(open);
        pos.bought = money_decimal(bought);
        pos.sold = money_decimal(sold);
        pos.saldo = money_decimal(open.wrapping_add(bought).wrapping_sub(sold));
        pos.ord_buy = money_decimal(0);
        pos.ord_buy_cond = money_decimal(0);
        pos.comission = money_decimal(commission);
        pos.asset = asset.to_owned();
        pos.short_name = short_name.to_owned();
        pos.register = register_name(state.reg).to_owned();
        Ok(vec![Event::MoneyPosition(state.pos.clone())])
    }

    /// R_OVERNIGHT.
    pub(crate) fn decode_overnight(&mut self, body: &[u8]) -> crate::Result<Vec<Event>> {
        let status = parse_overnight(body).map_err(rec_err)?;
        self.overnight = Overnight { status };
        Ok(Vec::new())
    }

    /// R_UNION.
    pub(crate) fn decode_union(&mut self, body: &[u8]) -> crate::Result<Vec<Event>> {
        let (name, unicat) = parse_union_category(body).map_err(rec_err)?;
        if unicat != 0 {
            self.union_categories.insert(name.clone(), unicat);
        }
        let union = Union {
            id: name,
            ..Default::default()
        };
        self.unions.push(union.clone());
        Ok(vec![Event::Union(union)])
    }

    pub(crate) fn accounts(&self) -> Vec<ClientAccount> {
        self.account_order
            .iter()
            .filter_map(|id| self.accounts.get(id))
            .map(|s| s.account.clone())
            .collect()
    }

    pub(crate) fn money_positions(&self) -> Vec<MoneyPosition> {
        self.position_order
            .iter()
            .filter_map(|k| self.positions.get(k))
            .map(|s| s.pos.clone())
            .collect()
    }

    pub(crate) fn sec_positions(&self) -> Vec<SecPosition> {
        self.sec_position_order
            .iter()
            .filter_map(|k| self.sec_positions.get(k))
            .cloned()
            .collect()
    }

    pub(crate) fn overnight(&self) -> Overnight {
        self.overnight.clone()
    }

    pub(crate) fn unions(&self) -> Vec<Union> {
        self.unions.clone()
    }

    /// The margin template categories in ascending order, each once.
    pub(crate) fn union_category_list(&self) -> Vec<u8> {
        let mut cats: Vec<u8> = self.union_categories.values().copied().collect();
        cats.sort_unstable();
        cats.dedup();
        cats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `resetAccountsLocked` (client_accounts.go) clears the client store, the positions,
    /// the unions and the overnight flag of the old session but keeps the union categories
    /// (the margin template keys of R_UNION).
    #[test]
    fn reset_keeps_union_categories() {
        let mut acc = Accounts::default();
        acc.union_categories.insert("TESTUNION".into(), 18);
        acc.unions.push(Union::default());
        acc.overnight = Overnight { status: true };
        acc.account_order.push(1);
        acc.position_order.push((1, MONEY_ASSET));
        acc.sec_position_order.push((1, 26));
        acc.reset();
        assert!(acc.unions.is_empty() && !acc.overnight.status);
        assert!(acc.account_order.is_empty() && acc.position_order.is_empty());
        assert!(acc.sec_position_order.is_empty());
        assert_eq!(acc.union_category_list(), [18]);
    }
}
