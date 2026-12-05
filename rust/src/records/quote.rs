//! Port of `native/records/quote.go`: R_QUOTES (0x07), the `<quotes>` order
//! book feed.

use super::{Catalog, Result, malformed};
use crate::model::{self, Decimal, Symbol};
use crate::wire;

/// One decoded level of an R_QUOTES record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct QuoteLevel {
    /// `b'B'` or `b'S'`.
    pub(crate) side: u8,
    /// Accumulated absolute price in wire units.
    pub(crate) price: i64,
    pub(crate) qty: i64,
    /// Marks a level whose accumulated price stayed below 1: the DLL looks the
    /// level up and marks it instead of adding one (I, not observed live).
    pub(crate) deleted: bool,
}

/// One decoded R_QUOTES record: W secid, W board, then levels until 0xFF: B
/// side, L price delta, L quantity; the absolute price is the running sum of
/// the deltas and keeps accumulating across the B -> S transition (RE-1
/// FUN_1803bdc40, validated against the 40/40 DLL levels of the r10 capture).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Quotes {
    pub(crate) sec_id: u16,
    pub(crate) board: u16,
    pub(crate) levels: Vec<QuoteLevel>,
}

/// Decodes the body of an R_QUOTES record.
///
/// Not recovered (I): the optional L between the price delta and the quantity
/// (read by the DLL when FUN_18024f280(ctx, secid) != 0, rendered as `<yield>`)
/// and the `<source>` variant of `<quote>`; the demo TQBR records carry
/// neither. This is a blocker for yield-bearing modes only (separate RE card
/// if needed).
pub(crate) fn parse_quotes(body: &[u8]) -> Result<Quotes> {
    let mut r = wire::Reader::new(body);
    let sec_id = r.uint16().map_err(|e| malformed("R_QUOTES secid", e))?;
    let board = r.uint16().map_err(|e| malformed("R_QUOTES board", e))?;
    let mut q = Quotes {
        sec_id,
        board,
        levels: Vec::new(),
    };
    let mut price: i64 = 0;
    loop {
        let side = r.byte().map_err(|e| malformed("R_QUOTES side", e))?;
        if side == 0xff {
            return Ok(q);
        }
        if side != b'B' && side != b'S' {
            return Err(super::RecordsError::Malformed(format!(
                "R_QUOTES side: unexpected {side:#04x}"
            )));
        }
        let delta = r
            .int32()
            .map_err(|e| malformed("R_QUOTES price delta", e))?;
        let qty = r.int32().map_err(|e| malformed("R_QUOTES quantity", e))?;
        price = price.wrapping_add(i64::from(delta));
        q.levels.push(QuoteLevel {
            side,
            price,
            qty: i64::from(qty),
            deleted: price < 1,
        });
    }
}

impl Quotes {
    /// Builds the typed `<quotes>` event, resolving the security, the board
    /// code and the price decimals from the catalog.
    pub(crate) fn event(&self, cat: Option<&Catalog>) -> model::Quotes {
        let mut ev = model::Quotes {
            sec_id: self.sec_id,
            ..Default::default()
        };
        let mut decimals = 0u8;
        if let Some(cat) = cat
            && let Some(sec) = cat.security(self.sec_id)
        {
            ev.symbol = Symbol::new("", sec.sec_code.clone());
            if let Some(board) = cat.board(self.board) {
                ev.symbol.board = board.code.clone();
            }
            ev.board = ev.symbol.board.clone();
            decimals = cat.decimals(self.sec_id, self.board).unwrap_or(0);
        }
        for level in &self.levels {
            let mut quote = model::Quote {
                sec_id: self.sec_id,
                symbol: ev.symbol.clone(),
                // The DLL builds <price> before branching on buy/sell == -1
                // (asm 0x1800faa27/0x1800faad6), so a deletion still carries
                // the accumulated price; the quantity becomes -1.
                price: Decimal::new(level.price, decimals),
                ..Default::default()
            };
            let qty = if level.deleted { -1 } else { level.qty };
            if level.side == b'B' {
                quote.buy = qty;
            } else {
                quote.sell = qty;
            }
            ev.levels.push(quote);
        }
        ev
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::catalog::load_catalog;
    use crate::records::{TAG_QUOTES, records};
    use crate::testutil::{dec_norm, fixture, fixture_text, norm_num, xml_attr, xml_tag};
    use crate::wire::Writer;

    // The two R_QUOTES records of the r10 capture against the two DLL <quotes>
    // callbacks (40 levels: price deltas accumulated across the B -> S
    // transition, decimals of TQBR); typed comparison.
    #[test]
    fn quotes_match_dll() {
        let payload = fixture("records/testdata/quote-live.hex");
        let (recs, err) = records(&payload);
        assert!(err.is_none(), "Records: {err:?}");
        let text = fixture_text("records/testdata/quotes-dll.xml");
        let want: Vec<&str> = text.trim().split('\n').collect();
        assert!(
            recs.len() == 2 && want.len() == 2,
            "records/callbacks = {}/{}, want 2/2",
            recs.len(),
            want.len()
        );
        let catalog = load_catalog("main1-demo.hex.gz");
        let mut levels = 0;
        for (i, rec) in recs.iter().enumerate() {
            assert_eq!(rec.tag, TAG_QUOTES, "record {i}");
            let q = parse_quotes(&rec.body).unwrap_or_else(|e| panic!("record {i}: {e}"));
            levels += q.levels.len();
            let ev = q.event(Some(&catalog));
            let items: Vec<&str> = want[i].split("<quote ").skip(1).collect();
            assert_eq!(ev.levels.len(), items.len(), "record {i} levels");
            assert_eq!(ev.levels.len(), q.levels.len());
            for (j, (lv, xml)) in ev.levels.iter().zip(&items).enumerate() {
                let what = format!("record {i} level {j}");
                assert_eq!(
                    lv.sec_id.to_string(),
                    xml_attr(xml, "secid").unwrap(),
                    "{what}"
                );
                assert_eq!(lv.symbol.board, xml_tag(xml, "board").unwrap(), "{what}");
                assert_eq!(
                    lv.symbol.sec_code,
                    xml_tag(xml, "seccode").unwrap(),
                    "{what}"
                );
                assert_eq!(
                    dec_norm(lv.price),
                    norm_num(xml_tag(xml, "price").unwrap()),
                    "{what}"
                );
                assert_eq!(xml_tag(xml, "yield"), Some("0"), "{what}");
                assert!(lv.r#yield.is_none(), "{what}");
                match (xml_tag(xml, "buy"), xml_tag(xml, "sell")) {
                    (Some(b), None) => assert!(lv.buy.to_string() == b && lv.sell == 0, "{what}"),
                    (None, Some(s)) => assert!(lv.sell.to_string() == s && lv.buy == 0, "{what}"),
                    other => panic!("{what}: sides {other:?}"),
                }
            }
        }
        assert_eq!(levels, 40);
        // Values copied from the first DLL level (GAZP, TQBR).
        let first = parse_quotes(&recs[0].body).unwrap().event(Some(&catalog));
        assert_eq!(first.levels[0].price.to_string(), "112.03");
        assert_eq!(first.levels[0].buy, 300);
        assert_eq!(first.symbol.sec_code, "GAZP");
    }

    // The PDF 4.9 deletion form (I: not observed live): a level whose
    // accumulated price stays below 1 has buy/sell = -1.
    #[test]
    fn quotes_deletion_semantics() {
        let q = Quotes {
            sec_id: 1,
            board: 2,
            levels: vec![
                QuoteLevel {
                    side: b'B',
                    price: 0,
                    qty: 0,
                    deleted: true,
                },
                QuoteLevel {
                    side: b'S',
                    price: 0,
                    qty: 0,
                    deleted: true,
                },
            ],
        };
        let ev = q.event(None);
        assert!(
            ev.levels.len() == 2 && ev.levels[0].buy == -1 && ev.levels[1].sell == -1,
            "deletion levels = {:?}",
            ev.levels
        );
    }

    // The price<1 deletion branch: the level is marked deleted, keeps the
    // accumulated price, and the event exposes buy/sell = -1.
    #[test]
    fn quotes_parse_deletion() {
        let mut w = Writer::new();
        w.uint16(26);
        w.uint16(37);
        w.byte(b'B');
        w.int32(0); // accumulated price stays 0 (<1 -> deletion)
        w.int32(0);
        w.byte(0xff);
        let parsed = parse_quotes(w.bytes()).unwrap();
        assert!(
            parsed.levels.len() == 1 && parsed.levels[0].deleted && parsed.levels[0].price == 0,
            "levels = {:?}",
            parsed.levels
        );
        let ev = parsed.event(None);
        assert!(ev.levels.len() == 1 && ev.levels[0].buy == -1);
        assert_eq!(ev.levels[0].price.units, 0);
    }

    // The table-driven error path: short bodies, a bad side byte and a missing
    // 0xff terminator.
    #[test]
    fn parse_quotes_negatives() {
        let valid = [0x00, 0x1a, 0x00, 0x25, b'B', 0x00, 0x00, 0x01, 0xff];
        let cases: Vec<Vec<u8>> = vec![
            vec![],
            valid[..2].to_vec(),
            valid[..4].to_vec(),
            valid[..5].to_vec(),
            valid[..7].to_vec(),
            vec![0x00, 0x1a, 0x00, 0x25, b'X', 0x00, 0x00, 0xff],
            valid[..valid.len() - 1].to_vec(), // no 0xff terminator
        ];
        for (i, body) in cases.iter().enumerate() {
            assert!(
                parse_quotes(body).is_err(),
                "case {i} ({body:x?}) did not fail"
            );
        }
    }
}
