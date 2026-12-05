//! Port of `native/records/quotation.go`: R_QUOTATION (0x06), the
//! `<quotations>` feed.

use std::collections::BTreeMap;

use super::Result;
use super::secparam::point_cost_decimal;
use super::security::{Pit, SecNew};
use super::{Catalog, malformed};
use crate::model::{self, Decimal, Symbol, Timestamp};
use crate::wire;

/// Mask bits of the price fields (docs/protocol/alltrades.md, validated 99
/// fields / 0 mismatches). Bits 17, 39, 40, 41 are read by the DLL but not
/// printed (I).
const PRICE_BITS: &[u8] = &[6, 7, 14, 15, 16, 20, 26, 27, 28, 29, 30, 31, 42];
/// Mask bits of the plain integer fields.
const INT_BITS: &[u8] = &[0, 1, 2, 3, 4, 5, 8, 9, 10, 12];

/// One decoded R_QUOTATION record: W secid, W board, G mask and one packed int
/// value per set mask bit, in ascending bit order (RE-1 FUN_1803bc2f0,
/// validated against the 16 DLL callbacks of the E07/r9 capture).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Quotation {
    pub(crate) sec_id: u16,
    pub(crate) board: u16,
    pub(crate) mask: u64,
    /// The value of every set mask bit, keyed by the bit number.
    pub(crate) values: BTreeMap<u8, i64>,
}

/// Decodes the body of one R_QUOTATION record.
pub(crate) fn parse_quotation(body: &[u8]) -> Result<Quotation> {
    let mut r = wire::Reader::new(body);
    let sec_id = r.uint16().map_err(|e| malformed("R_QUOTATION secid", e))?;
    let board = r.uint16().map_err(|e| malformed("R_QUOTATION board", e))?;
    let mask = r.int64().map_err(|e| malformed("R_QUOTATION mask", e))? as u64;
    let mut q = Quotation {
        sec_id,
        board,
        mask,
        values: BTreeMap::new(),
    };
    for bit in 0..64u8 {
        if mask & (1u64 << bit) == 0 {
            continue;
        }
        let value = r
            .int32()
            .map_err(|e| malformed(&format!("R_QUOTATION bit {bit} value"), e))?;
        q.values.insert(bit, i64::from(value));
    }
    Ok(q)
}

impl Quotation {
    /// Builds the typed `<quotation>` event, resolving the security, the board
    /// code and the price decimals from the catalog. The time is formatted as
    /// UTC (S: the raw Unix second is printed as-is; the general rule is I).
    pub(crate) fn event(&self, cat: Option<&Catalog>) -> model::Quotation {
        let mut ev = model::Quotation {
            sec_id: self.sec_id,
            ..Default::default()
        };
        let Some(cat) = cat else {
            return ev;
        };
        let Some(sec) = cat.security(self.sec_id) else {
            // Unknown security: the price scale is unknown, so the price bits
            // are skipped (the integer/status fields still go out).
            for (&bit, &raw) in &self.values {
                apply(&mut ev.fields, bit, raw, None);
            }
            return ev;
        };
        ev.symbol = Symbol::new("", sec.sec_code.clone());
        if let Some(board) = cat.board(self.board) {
            ev.symbol.board = board.code.clone();
        }
        ev.board = ev.symbol.board.clone();
        let pit = quotation_pit(sec, self.board);
        let decimals = cat
            .decimals(self.sec_id, self.board)
            .or_else(|| pit.map(|p| p.decimals));
        if let Some(pit) = pit {
            ev.fields.point_cost = point_cost_ptr(pit.point_cost);
        }
        for (&bit, &raw) in &self.values {
            apply(&mut ev.fields, bit, raw, decimals);
        }
        ev
    }
}

/// Fills the typed field of one mask bit; `decimals` is `None` when the price
/// scale is unknown.
fn apply(fields: &mut model::QuotationFields, bit: u8, raw: i64, decimals: Option<u8>) {
    if INT_BITS.contains(&bit) {
        let v = Some(raw);
        match bit {
            0 => fields.bid_depth_t = v,
            1 => fields.num_bids = v,
            2 => fields.offer_depth_t = v,
            3 => fields.num_offers = v,
            4 => fields.bid_depth = v,
            5 => fields.offer_depth = v,
            8 => fields.num_trades = v,
            9 => fields.vol_today = v,
            10 => fields.open_positions = v,
            _ => fields.quantity = v,
        }
    } else if PRICE_BITS.contains(&bit) {
        let Some(scale) = decimals else {
            return;
        };
        let v = Some(Decimal::new(raw, scale));
        match bit {
            6 => fields.bid = v,
            7 => fields.offer = v,
            14 => fields.last = v,
            15 => fields.change = v,
            16 => fields.price_minus_prev_wa_price = v,
            20 => fields.wa_price = v,
            26 => fields.high_bid = v,
            27 => fields.low_offer = v,
            28 => fields.high = v,
            29 => fields.low = v,
            30 => fields.open = v,
            31 => fields.close_price = v,
            _ => fields.l_current_price = v,
        }
    } else {
        // Time, valtoday, status, tradingstatus, buy/sell deposit.
        match bit {
            13 => fields.time = Some(quotation_time(raw)),
            18 => fields.val_today = Some(Decimal::new(raw, 3)),
            33 => fields.status = Some(char::from(raw as u8).to_string()),
            34 => fields.trading_status = Some(char::from(raw as u8).to_string()),
            54 => fields.buy_deposit = Some(Decimal::new(raw, 2)),
            55 => fields.sell_deposit = Some(Decimal::new(raw, 2)),
            _ => {}
        }
    }
}

/// Formats the DLL `<time>`: below a day it is the seconds of the trading day
/// (HH:MM:SS), otherwise the server wall clock of the Unix second.
fn quotation_time(raw: i64) -> String {
    if (0..86400).contains(&raw) {
        format_seconds_of_day(raw)
    } else {
        // The DLL prints the wire Unix second as UTC without a zone shift (S:
        // the HYDR/MCT callback shows 17:04:32 for the raw second).
        let (y, mo, d, h, mi, s, _) = Timestamp::from_unix_secs_offset(raw, 0).civil();
        format!("{d:02}.{mo:02}.{y:04} {h:02}:{mi:02}:{s:02}")
    }
}

fn format_seconds_of_day(sec: i64) -> String {
    format!("{:02}:{:02}:{:02}", sec / 3600, (sec % 3600) / 60, sec % 60)
}

/// The catalog point cost as an exact decimal (`%g`, six significant digits,
/// as the DLL prints it); `None` for zero.
pub(crate) fn point_cost_ptr(v: f64) -> Option<Decimal> {
    if v == 0.0 {
        return None;
    }
    Some(point_cost_decimal(v))
}

/// Returns the R_SEC_NEW pit of the board the quotation belongs to.
pub(crate) fn quotation_pit(sec: &SecNew, board: u16) -> Option<&Pit> {
    sec.pits.iter().find(|p| p.board == board)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Decimal;
    use crate::records::catalog::load_catalog;
    use crate::records::security::{Pit, SecNew};
    use crate::records::{TAG_QUOTATION, records};
    use crate::testutil::{
        assert_dec, assert_int, assert_str, fixture, fixture_text, xml_attr, xml_tag,
    };
    use crate::wire::Writer;

    // Limitation (docs/deepseek/task-index.md §8.12: the fixture window is outside
    // the recorded main1 chunk; the catalog identity is seeded from the callbacks).
    // The price scale per secid from the r9 capture (S).
    fn quotation_decimals(secid: u16) -> u8 {
        match secid {
            20583 | 20573 => 0,
            379 => 2,
            2 => 4,
            8326 => 2,
            _ => 0,
        }
    }

    // The 16 R_QUOTATION records of the r9 capture are compared field by field
    // with the 16 DLL callbacks (typed; the byte-for-byte XML render is the
    // golden test of the xmlcompat task).
    #[test]
    fn quotations_match_dll() {
        let payload = fixture("records/testdata/quotation-live.hex");
        let (recs, err) = records(&payload);
        assert!(err.is_none(), "Records: {err:?}");
        let text = fixture_text("records/testdata/quotations-dll.xml");
        let want: Vec<&str> = text.trim().split('\n').collect();
        assert!(
            recs.len() == 16 && want.len() == 16,
            "records/callbacks = {}/{}, want 16/16",
            recs.len(),
            want.len()
        );
        let mut catalog = load_catalog("main1-demo.hex.gz");
        let mut seen = std::collections::HashSet::new();
        for line in &want {
            let secid: u16 = xml_attr(line, "secid").unwrap().parse().unwrap();
            if !seen.insert(secid) {
                continue;
            }
            let board = xml_tag(line, "board").unwrap();
            let code = xml_tag(line, "seccode").unwrap();
            let b = catalog
                .board_by_code(board)
                .unwrap_or_else(|| panic!("board {board:?} is not in the startup dictionary"))
                .num;
            let point_cost = xml_tag(line, "point_cost").map_or(0.0, |c| c.parse().unwrap());
            catalog.add_security(SecNew {
                sec_id: secid,
                sec_code: code.to_owned(),
                pits: vec![Pit {
                    board: b,
                    decimals: quotation_decimals(secid),
                    point_cost,
                    default: true,
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        for (i, rec) in recs.iter().enumerate() {
            assert_eq!(rec.tag, TAG_QUOTATION, "record {i}");
            let q = parse_quotation(&rec.body).unwrap_or_else(|e| panic!("record {i}: {e}"));
            let ev = q.event(Some(&catalog));
            let line = want[i];
            let f = &ev.fields;
            assert_eq!(ev.sec_id.to_string(), xml_attr(line, "secid").unwrap());
            assert_eq!(ev.board, xml_tag(line, "board").unwrap());
            assert_eq!(ev.symbol.board, ev.board);
            assert_eq!(ev.symbol.sec_code, xml_tag(line, "seccode").unwrap());
            // The DLL prints point_cost only in the first callback of a
            // security (render-time state, golden task): compare it when present.
            if xml_tag(line, "point_cost").is_some() {
                assert_dec(line, "point_cost", f.point_cost);
            }
            for (tag, got) in [
                ("bid", f.bid),
                ("offer", f.offer),
                ("last", f.last),
                ("change", f.change),
                ("priceminusprevwaprice", f.price_minus_prev_wa_price),
                ("waprice", f.wa_price),
                ("highbid", f.high_bid),
                ("lowoffer", f.low_offer),
                ("high", f.high),
                ("low", f.low),
                ("open", f.open),
                ("closeprice", f.close_price),
                ("lcurrentprice", f.l_current_price),
                ("valtoday", f.val_today),
                ("buydeposit", f.buy_deposit),
                ("selldeposit", f.sell_deposit),
            ] {
                assert_dec(line, tag, got);
            }
            for (tag, got) in [
                ("biddeptht", f.bid_depth_t),
                ("numbids", f.num_bids),
                ("offerdeptht", f.offer_depth_t),
                ("numoffers", f.num_offers),
                ("biddepth", f.bid_depth),
                ("offerdepth", f.offer_depth),
                ("numtrades", f.num_trades),
                ("voltoday", f.vol_today),
                ("openpositions", f.open_positions),
                ("quantity", f.quantity),
            ] {
                assert_int(line, tag, got);
            }
            assert_str(line, "time", f.time.as_deref());
            assert_str(line, "status", f.status.as_deref());
            assert_str(line, "tradingstatus", f.trading_status.as_deref());
        }
        // Values copied from the first DLL callback (SiZ6, FUT, scale 0).
        let first = parse_quotation(&recs[0].body)
            .unwrap()
            .event(Some(&catalog));
        assert_eq!(first.fields.last, Some(Decimal::new(71586, 0)));
        assert_eq!(first.fields.buy_deposit, Some(Decimal::new(751686, 2)));
        assert_eq!(first.fields.open_positions, Some(223676));
        assert_eq!(first.fields.point_cost, Some(Decimal::new(100, 0)));
    }

    // Review Focus 4: the same security in two modes with decimals 4 and 2
    // renders the same raw value with the mode scale.
    #[test]
    fn quotation_uses_board_decimals() {
        let mut catalog = load_catalog("main1-demo.hex.gz");
        let tqbr = catalog.board_by_code("TQBR").expect("no TQBR board").num;
        let mct = catalog.board_by_code("MCT").expect("no MCT board").num;
        catalog.add_security(SecNew {
            sec_id: 1000,
            sec_code: "HYDR".into(),
            pits: vec![
                Pit {
                    board: tqbr,
                    decimals: 4,
                    ..Default::default()
                },
                Pit {
                    board: mct,
                    decimals: 2,
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let build = |board: u16, value: i32| {
            let mut w = Writer::new();
            w.uint16(1000);
            w.uint16(board);
            w.int64(1 << 14); // bit 14 = last
            w.int32(value);
            parse_quotation(w.bytes()).unwrap().event(Some(&catalog))
        };
        let tqbr_ev = build(tqbr, 4968);
        let mct_ev = build(mct, 3590);
        assert_eq!(tqbr_ev.fields.last, Some(Decimal::new(4968, 4)));
        assert_eq!(mct_ev.fields.last, Some(Decimal::new(3590, 2)));
        // The DLL texts of the two values (rendered form: golden task).
        assert_eq!(tqbr_ev.fields.last.unwrap().to_string(), "0.4968");
        assert_eq!(mct_ev.fields.last.unwrap().to_string(), "35.9");
    }

    #[test]
    fn quotation_time_and_unknown_security() {
        // Below a day: seconds of the trading day; above: the server wall clock.
        assert_eq!(quotation_time(67495), "18:44:55");
        assert_eq!(quotation_time(1_793_865_395), "05.11.2026 07:56:35");
        // An unknown security keeps the integer fields and skips the prices.
        let mut w = Writer::new();
        w.uint16(65000);
        w.uint16(1);
        w.int64((1 << 14) | (1 << 12));
        w.int32(5);
        w.int32(6);
        let ev = parse_quotation(w.bytes())
            .unwrap()
            .event(Some(&load_catalog("main1-demo.hex.gz")));
        assert_eq!(ev.fields.last, None);
        assert_eq!(ev.fields.quantity, Some(5), "bit 12 is read before bit 14");
        assert_eq!(
            parse_quotation(w.bytes()).unwrap().event(None).sec_id,
            65000
        );
    }

    #[test]
    fn parse_quotation_rejects_truncated() {
        let mut w = Writer::new();
        w.uint16(7);
        w.uint16(1);
        w.int64(1 << 14);
        w.int32(5);
        let full = w.into_bytes();
        for n in 0..full.len() {
            assert!(parse_quotation(&full[..n]).is_err(), "prefix {n}");
        }
        assert!(parse_quotation(&full).is_ok());
    }
}
