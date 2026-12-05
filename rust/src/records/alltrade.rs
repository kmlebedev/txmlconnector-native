//! Port of `native/records/alltrade.go`: R_ALLTRADE and the reconnect dedup.

use std::collections::HashMap;

use super::Result;
use super::startup::StickyReader;
use crate::model::{self, AllTrade, Symbol};

/// Decodes an R_ALLTRADE body.
pub(crate) fn parse_all_trade(body: &[u8]) -> Result<AllTrade> {
    let mut r = StickyReader::new(body);
    let mut t = AllTrade {
        sec_id: r.word(),
        board: r.word(),
        trade_no: r.int64(),
        time: i64::from(r.int32()),
        price: i64::from(r.int32()),
        quantity: i64::from(r.int32()),
        flags: r.word(),
        millis: 1000,
        ..Default::default()
    };
    let f = t.flags;
    if f & model::ALL_TRADE_PERIOD != 0 {
        t.period = r.byte();
    }
    if f & model::ALL_TRADE_FIELD2 != 0 {
        t.field2 = r.int32();
    }
    if f & model::ALL_TRADE_FIELD4 != 0 {
        t.field4 = r.int64();
    }
    if f & model::ALL_TRADE_FIELD2 != 0 {
        t.field2_long = r.int64();
    }
    if f & model::ALL_TRADE_BUY_SELL != 0 {
        t.buy_sell = r.byte();
    }
    if f & model::ALL_TRADE_TEXT != 0 {
        t.text = r.str(0xc);
    }
    if f & model::ALL_TRADE_BLOCK20 != 0 {
        t.block20 = [
            i64::from(r.int32()),
            i64::from(r.int32()),
            r.int64(),
            r.int64(),
        ];
    }
    if f & model::ALL_TRADE_OPEN_INTEREST != 0 {
        t.open_int = i64::from(r.int32());
    }
    if f & model::ALL_TRADE_CURRENCY != 0 {
        t.currency = r.str(4);
    }
    if f & model::ALL_TRADE_MILLIS != 0 {
        t.millis = r.word();
    }
    r.finish("R_ALLTRADE")?;
    Ok(t)
}

/// Drops trades whose number is not above the last one seen for the same
/// security, as the DLL does ("old ALLTRADE No" in its log). It keeps replays
/// after a reconnect out of the feed.
///
/// The caller that knows the stable symbol (board code + seccode, which
/// survives a reconnect that changes the session-local secid) passes it to
/// [`TradeDedup::fresh_symbol`]; [`TradeDedup::fresh`] is the fallback keyed by
/// the raw (secid, board) pair for securities the catalog does not know.
#[derive(Debug, Default)]
pub(crate) struct TradeDedup {
    last: HashMap<Symbol, i64>,
    last_raw: HashMap<(u16, u16), i64>,
}

impl TradeDedup {
    /// Reports whether `t` is new for `sym` and records it. The symbol is
    /// stable across sessions, so a trade replayed by the new session after a
    /// reconnect (same trade number, new secid) is dropped.
    pub(crate) fn fresh_symbol(&mut self, t: &AllTrade, sym: &Symbol) -> bool {
        if let Some(&last) = self.last.get(sym)
            && t.trade_no <= last
        {
            return false;
        }
        self.last.insert(sym.clone(), t.trade_no);
        true
    }

    /// Reports whether `t` is new, keyed by the session-local (secid, board)
    /// pair. It is used when the security cannot be resolved to a stable symbol.
    pub(crate) fn fresh(&mut self, t: &AllTrade) -> bool {
        let key = (t.sec_id, t.board);
        if let Some(&last) = self.last_raw.get(&key)
            && t.trade_no <= last
        {
            return false;
        }
        self.last_raw.insert(key, t.trade_no);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{self, Decimal, Symbol, Timestamp};
    use crate::records::catalog::Catalog;
    use crate::records::security::{Pit, SecNew};
    use crate::records::startup::load_startup;
    use crate::records::{Record, TAG_DATE, records};
    use crate::testutil::fixture;
    use crate::wire::Writer;
    use std::sync::Arc;

    const HOUR_NS: i64 = 3_600_000_000_000;

    // What the DLL knew in the replayed demo session: TQBR is board 37; SBER,
    // GAZP, LKOH, VTBR with their TQBR price decimals; trading day 2026-11-03.
    fn oracle_catalog() -> Catalog {
        let mut c = Catalog::new(Arc::new(load_startup()));
        for (id, code, dec) in [
            (26u16, "SBER", 2u8),
            (379, "GAZP", 2),
            (4, "LKOH", 1),
            (889, "VTBR", 3),
        ] {
            c.add_security(SecNew {
                sec_id: id,
                sec_code: code.into(),
                pits: vec![Pit {
                    board: 37,
                    decimals: dec,
                    default: true,
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        let mut w = Writer::new();
        w.int32(1793664000);
        c.apply(&Record {
            tag: TAG_DATE,
            body: w.into_bytes(),
        })
        .unwrap();
        c
    }

    #[test]
    fn parse_all_trade_optional_fields() {
        let (recs, err) = records(&fixture("records/testdata/alltrades-inject1.hex"));
        assert!(err.is_none(), "{err:?}");
        let gazp = parse_all_trade(&recs[2].body).unwrap();
        assert!(
            gazp.sec_id == 379
                && gazp.field4 == 555555
                && gazp.text == "REF12"
                && gazp.open_int == 777
                && gazp.currency == "RUB"
                && gazp.millis == 250
                && gazp.price == 12345,
            "GAZP = {gazp:?}"
        );
        let lkoh = parse_all_trade(&recs[3].body).unwrap();
        assert_eq!(lkoh.block20, [11, 22, 33, 44], "LKOH = {lkoh:?}");
    }

    // The typed conversion against the values the DLL and the native client
    // tests expect: symbols and decimals from the catalog, the UTC instant from
    // the -3h server bias, the wall clock for <time>.
    #[test]
    fn catalog_trade() {
        let c = oracle_catalog();
        let (recs, err) = records(&fixture("records/testdata/alltrades-inject1.hex"));
        assert!(err.is_none(), "{err:?}");
        let mut dedup = TradeDedup::default();
        let mut trades: Vec<model::Trade> = Vec::new();
        for r in &recs {
            let raw = parse_all_trade(&r.body).unwrap();
            if dedup.fresh(&raw) {
                trades.push(c.trade(&raw, -3 * HOUR_NS));
            }
        }
        assert_eq!(trades.len(), 5, "converted {} trades, want 5", trades.len());
        let sber = &trades[0];
        assert!(
            sber.sec_id == 26
                && sber.sec_code == "SBER"
                && sber.board == "TQBR"
                && sber.trade_no == 9000000001
                && sber.price == Decimal::new(30512, 2)
                && sber.quantity == 3
                && sber.period == b'B'
                && sber.buy_sell == 0
                && !sber.has_open_interest,
            "SBER = {sber:?}"
        );
        let wall = Timestamp::from_civil(2026, 11, 3, 23, 53, 20, 0).unix_seconds();
        assert_eq!(sber.wall_time, wall, "SBER wall time");
        assert_eq!(
            sber.time,
            Timestamp::from_civil(2026, 11, 3, 20, 53, 20, 0),
            "SBER time = {:?}",
            sber.time
        );
        // The decoded record stays available to consumers as Trade.Raw.
        assert!(
            sber.raw.trade_no == 9000000001
                && sber.raw.price == 30512
                && sber.raw.sec_id == 26
                && sber.raw.flags & model::ALL_TRADE_OPEN_INTEREST == 0,
            "SBER raw = {:?}",
            sber.raw
        );
        let gazp = &trades[2];
        assert!(
            gazp.sec_code == "GAZP"
                && gazp.has_open_interest
                && gazp.open_interest == 777
                && gazp.millis == 250
                && gazp.time == Timestamp::from_civil(2026, 11, 3, 20, 53, 22, 250_000_000),
            "GAZP = {gazp:?}"
        );
    }

    // Covers the reconnect replay: the new session assigns a different
    // session-local secid to the same security, so the stable Symbol key must
    // still drop the trade delivered before the reconnect (Review Focus 3).
    #[test]
    fn trade_dedup_symbol_survives_secid_change() {
        let mut d = TradeDedup::default();
        let sym = Symbol::new("TQBR", "SBER");
        let t = |sec_id: u16, trade_no: i64| model::AllTrade {
            sec_id,
            board: 37,
            trade_no,
            ..Default::default()
        };
        assert!(
            d.fresh_symbol(&t(26, 9000000001), &sym),
            "the first trade must be fresh"
        );
        assert!(
            !d.fresh_symbol(&t(27, 9000000001), &sym),
            "a replay with the same trade number and a new secid must be dropped"
        );
        assert!(
            d.fresh_symbol(&t(27, 9000000002), &sym),
            "the next trade must be fresh"
        );
    }

    // Securities the catalog does not know: the fallback keeps the
    // session-local (secid, board) dedup of the DLL.
    #[test]
    fn trade_dedup_raw_fallback() {
        let mut d = TradeDedup::default();
        let t = model::AllTrade {
            sec_id: 889,
            board: 37,
            trade_no: 1,
            ..Default::default()
        };
        assert!(d.fresh(&t), "the first trade must be fresh");
        assert!(!d.fresh(&t), "the same raw trade must be dropped");
    }
}
