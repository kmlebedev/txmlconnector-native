//! Port of `native/records/catalog.go`: resolves session-local ids from RQ_MAIN
//! records, the board numbers from RQ_STARTUP and the securities from
//! R_SEC_NEW. The secid is stable only within one connection
//! (TXmlConnector.pdf, p. 13), so a catalog belongs to a session.

use std::collections::HashMap;

use super::security::{SecNew, parse_sec_new};
use super::startup::SharedStartup;
use super::{Record, RecordsError, Result, TAG_DATE, TAG_SEC_NEW, attr_tag, trade_date};
use crate::model::{self, AllTrade, Board, Decimal, Timestamp, Trade};
use crate::wire;

const NANOS: i64 = 1_000_000_000;
const MILLI: i64 = 1_000_000;

/// The catalog of one session.
#[derive(Debug)]
pub(crate) struct Catalog {
    startup: SharedStartup,
    boards: HashMap<u16, Board>,
    codes: HashMap<String, Board>,
    secs: HashMap<u16, SecNew>,
    /// (board code, seccode) -> secid.
    symbols: HashMap<(String, String), u16>,
    /// R_SEC_NEW arrival order, the order the DLL reports.
    order: Vec<u16>,
    /// How many of `order` the last `<securities>` chunk already emitted.
    delivered: usize,
    trade_date: i64,
}

impl Catalog {
    /// Builds a catalog from the RQ_STARTUP dictionaries.
    pub(crate) fn new(st: SharedStartup) -> Self {
        let mut boards = HashMap::new();
        let mut codes = HashMap::new();
        for b in &st.boards {
            boards.insert(b.num, b.clone());
            codes.insert(b.code.clone(), b.clone());
        }
        Self {
            startup: st,
            boards,
            codes,
            secs: HashMap::new(),
            symbols: HashMap::new(),
            order: Vec::new(),
            delivered: 0,
            trade_date: 0,
        }
    }

    /// Returns the securities added since the last call: the chunk the DLL emits in one `<securities>` callback per RQ_MAIN poll.
    pub(crate) fn drain_pending(&mut self) -> Vec<SecNew> {
        if self.delivered >= self.order.len() {
            return Vec::new();
        }
        let out = self.order[self.delivered..]
            .iter()
            .filter_map(|id| self.secs.get(id).cloned())
            .collect();
        self.delivered = self.order.len();
        out
    }

    /// Returns the dictionaries the catalog was built from.
    pub(crate) fn startup(&self) -> &SharedStartup {
        &self.startup
    }

    /// Records what the catalog tracks (R_SEC_NEW, R_DATE) and reports whether the record was used.
    pub(crate) fn apply(&mut self, rec: &Record) -> Result<bool> {
        match rec.tag {
            TAG_SEC_NEW => {
                let s = parse_sec_new(&rec.body)?;
                self.add_security(s);
                Ok(true)
            }
            TAG_DATE => {
                self.trade_date = trade_date(rec)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Registers a security under every board it has parameters for.
    pub(crate) fn add_security(&mut self, s: SecNew) {
        if !self.secs.contains_key(&s.sec_id) {
            self.order.push(s.sec_id);
        }
        for p in &s.pits {
            if let Some(b) = self.boards.get(&p.board) {
                self.symbols
                    .insert((b.code.clone(), s.sec_code.clone()), s.sec_id);
            }
        }
        self.secs.insert(s.sec_id, s);
    }

    /// Returns the number of securities.
    pub(crate) fn len(&self) -> usize {
        self.secs.len()
    }

    /// The R_DATE value: Unix seconds at 00:00 of the trading day.
    pub(crate) fn trade_date(&self) -> i64 {
        self.trade_date
    }

    /// Returns a security by its session-local id.
    pub(crate) fn security(&self, secid: u16) -> Option<&SecNew> {
        self.secs.get(&secid)
    }

    /// Returns a board dictionary record by its wire number.
    pub(crate) fn board(&self, num: u16) -> Option<&Board> {
        self.boards.get(&num)
    }

    /// Returns a board dictionary record by its code.
    pub(crate) fn board_by_code(&self, code: &str) -> Option<&Board> {
        self.codes.get(code)
    }

    /// Finds a security by board code and seccode.
    pub(crate) fn lookup(&self, board: &str, seccode: &str) -> Option<(&SecNew, &Board)> {
        let id = self.symbols.get(&(board.to_owned(), seccode.to_owned()))?;
        Some((self.secs.get(id)?, self.codes.get(board)?))
    }

    /// Returns the price decimals of a security on a board: the pit for that board, else the default pit.
    pub(crate) fn decimals(&self, secid: u16, board: u16) -> Option<u8> {
        let s = self.secs.get(&secid)?;
        if let Some(p) = s.pits.iter().find(|p| p.board == board) {
            return Some(p.decimals);
        }
        s.default_pit().map(|p| p.decimals)
    }

    /// Returns the securities after the first `n` in R_SEC_NEW arrival order.
    pub(crate) fn since(&self, n: isize) -> Vec<SecNew> {
        let n = usize::try_from(n).unwrap_or(0);
        if n >= self.order.len() {
            return Vec::new();
        }
        self.order[n..]
            .iter()
            .filter_map(|id| self.secs.get(id).cloned())
            .collect()
    }

    /// Returns the known securities in R_SEC_NEW arrival order.
    pub(crate) fn list(&self) -> Vec<SecNew> {
        self.since(0)
    }

    /// Converts a decoded R_ALLTRADE record to the typed model trade. It
    /// resolves the security and board names and the price decimals from the
    /// catalog and the trade instant from the RQ_TIME bias: `bias` is the
    /// server time-zone shift in nanoseconds, UTC = wall clock + bias. The
    /// wall clock itself is kept in `wall_time` for the DLL-compatible
    /// `<time>` rendering.
    pub(crate) fn trade(&self, a: &AllTrade, bias: i64) -> Trade {
        let wall = if a.time == 0 { self.trade_date } else { a.time };
        let mut ns = wall.saturating_mul(NANOS).saturating_add(bias);
        if a.millis < 1000 {
            ns = ns.saturating_add(i64::from(a.millis) * MILLI);
        }
        let mut t = Trade {
            sec_id: a.sec_id,
            trade_no: a.trade_no,
            time: Timestamp::from_unix_nanos(ns),
            wall_time: wall,
            millis: a.millis,
            price: Decimal::new(a.price, 0),
            quantity: a.quantity,
            buy_sell: a.buy_sell,
            period: a.period,
            raw: a.clone(),
            ..Default::default()
        };
        if let Some(s) = self.secs.get(&a.sec_id) {
            t.sec_code = s.sec_code.clone();
        }
        if let Some(b) = self.boards.get(&a.board) {
            t.board = b.code.clone();
        }
        t.price.scale = self.decimals(a.sec_id, a.board).unwrap_or(0);
        if a.flags & model::ALL_TRADE_OPEN_INTEREST != 0 {
            t.open_interest = a.open_int;
            t.has_open_interest = true;
        }
        t
    }

    /// Updates derived state for record tags that mutate a security: the
    /// attribute tags R_SEC_ZALOG/OBLIG/ONOFF/MKT_PERMIT rewrite bytes of the
    /// record the same way FUN_180264150 does, so later `<securities>` output
    /// reflects them.
    pub(crate) fn apply_mutations(&mut self, rec: &Record) -> Result<bool> {
        if rec.tag == TAG_SEC_NEW || rec.tag == TAG_DATE {
            return self.apply(rec);
        }
        if attr_tag(rec.tag).is_none() {
            return Ok(false);
        }
        if rec.body.len() < 3 {
            return Err(RecordsError::Malformed(format!(
                "attribute record {:#04x}: short body",
                rec.tag
            )));
        }
        let mut r = wire::Reader::new(&rec.body);
        let id = r.uint16().unwrap_or(0);
        let v = r.byte().unwrap_or(0);
        let Some(s) = self.secs.get_mut(&id) else {
            return Ok(true); // the DLL logs Unknown secid and skips
        };
        match rec.tag {
            // R_SEC_ONOFF: low two bits of the flags byte.
            0x0d => s.flags = s.flags & 0xfc | v,
            // R_SEC_MKT_PERMIT: market-permission bit.
            0x0e => {
                if v != 0 {
                    s.flags |= 4;
                } else {
                    s.flags &= !4;
                }
            }
            _ => {}
        }
        Ok(true)
    }
}

/// Builds a session catalog from the RQ_STARTUP fixture and applies the catalog records of `fixture_name` (the Go oracle `LoadCatalog`).
#[cfg(test)]
pub(crate) fn load_catalog(fixture_name: &str) -> Catalog {
    use super::records;
    use super::startup::load_startup;
    let mut c = Catalog::new(std::sync::Arc::new(load_startup()));
    let (recs, err) = records(&crate::testutil::fixture(&format!(
        "records/testdata/{fixture_name}"
    )));
    assert!(err.is_none(), "oracle: {fixture_name}: {err:?}");
    for r in &recs {
        c.apply_mutations(r)
            .unwrap_or_else(|e| panic!("oracle: {fixture_name}: {e}"));
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Startup;
    use crate::records::Record;
    use crate::records::security::{Pit, SecNew};
    use crate::records::startup::load_startup;
    use std::sync::Arc;

    // The attribute-update state machine that rewrites the R_SEC_NEW bytes:
    // R_SEC_MKT_PERMIT (0x0e) sets or clears the market-permission bit,
    // R_SEC_ONOFF (0x0d) the low tradability bits.
    #[test]
    fn catalog_apply_mutations() {
        let mut c = Catalog::new(Arc::new(load_startup()));
        let s = SecNew {
            sec_id: 700,
            kind: 0,
            market: 1,
            sec_code: "TEST".into(),
            class: b'E',
            flags: 0x0f,
            pits: vec![Pit {
                board: 37,
                decimals: 2,
                min_step: 1,
                lot_size: 1,
                lot_divider: 1,
                point_cost: 1.0,
                default: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        c.add_security(s.clone());
        let body = vec![(s.sec_id >> 8) as u8, s.sec_id as u8, 0x00];
        c.apply_mutations(&Record {
            tag: 0x0e,
            body: body.clone(),
        })
        .unwrap();
        let got = c.security(700).unwrap();
        assert_eq!(
            got.flags & 4,
            0,
            "R_SEC_MKT_PERMIT=0 must clear the permit bit: {:#x}",
            got.flags
        );
        c.apply_mutations(&Record { tag: 0x0d, body }).unwrap();
        let got = c.security(700).unwrap();
        assert_eq!(
            got.flags & 3,
            0,
            "R_SEC_ONOFF=0 must clear the tradability bits: {:#x}",
            got.flags
        );
    }

    #[test]
    fn catalog_since() {
        let sec = |id: u16, code: &str| SecNew {
            sec_id: id,
            sec_code: code.into(),
            ..Default::default()
        };
        let mut c = Catalog::new(Arc::new(Startup::default()));
        c.add_security(sec(1, "A"));
        c.add_security(sec(2, "B"));
        c.add_security(sec(1, "A")); // repeat: not a new arrival
        c.add_security(sec(3, "C"));
        let got = c.since(1);
        assert!(
            got.len() == 2 && got[0].sec_id == 2 && got[1].sec_id == 3,
            "Since(1) = {got:?}, want secids 2, 3"
        );
        assert!(
            c.since(3).is_empty() && c.since(10).is_empty(),
            "Since past the end must be empty"
        );
        assert_eq!(c.since(-1).len(), 3, "Since(-1) must return all");
    }
}
