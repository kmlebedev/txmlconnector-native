//! Port of `native/records/stoporder.go`.
use super::catalog::Catalog;
use super::startup::StickyReader;
use super::{RecordsError, Result};
use crate::model;

// R_STOP (0x54, sized), the conditional/stop order record: `TAG_STOP_ORDER` in
// `records/mod.rs`.

/// One decoded R_STOP body (orders.md, D+O).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StopOrder {
    pub(crate) stop_order_id: u64,
    pub(crate) mask: u64,
    pub(crate) sec_id: u16,
    pub(crate) has_sec: bool,
    pub(crate) board_id: u16,
    pub(crate) client_id: i64,
    pub(crate) has_client: bool,
    pub(crate) buy_sell: u8,
    pub(crate) status: i64,
    pub(crate) has_status: bool,
    pub(crate) has_board: bool,
    pub(crate) has_buy_sell: bool,
}

/// The DLL `<result>` for a stop order without a status.
const STOP_STATUS_RESULT: &str = "{50} Статус заявки не определен.";

/// Decodes one 0x54 body: L stop_order_id, L mask, then the fields selected by
/// the mask in the documented order (orders.md R_STOP).
pub(crate) fn parse_stop_order(body: &[u8]) -> Result<StopOrder> {
    let mut out = StopOrder::default();
    let mut r = StickyReader::new(body);
    out.stop_order_id = u64::from(r.int32() as u32);
    r.finish("R_STOP id")?;
    out.mask = u64::from(r.int32() as u32);
    r.finish("R_STOP mask")?;
    // The fields in the documented mask order; bit 0x80 is the status block
    // handled below.
    const BITS: [u64; 15] = [
        1, 2, 4, 8, 0x10, 0x20, 0x40, 0x100, 0x200, 0x400, 0x800, 0x1000, 0x2000, 0x4000, 0x8000,
    ];
    for bit in BITS {
        if out.mask & bit == 0 {
            continue;
        }
        match bit {
            1 => {
                out.status = i64::from(r.byte());
                out.has_status = true;
            }
            2 | 4 | 8 | 0x2000 | 0x8000 => {
                r.int32();
            }
            0x10 | 0x4000 => {
                r.str(12);
            }
            0x20 | 0x40 => {
                r.int64();
            }
            0x100 => {
                out.sec_id = r.word();
                out.has_sec = true;
            }
            0x200 => {
                out.board_id = r.word();
                out.has_board = r.ok();
            }
            0x400 => {
                out.client_id = i64::from(r.int32());
                out.has_client = true;
            }
            0x800 => {
                out.buy_sell = r.byte();
                out.has_buy_sell = r.ok();
            }
            _ => {
                r.word(); // 0x1000
            }
        }
        r.finish(&format!("R_STOP mask {bit:#x}"))?;
    }
    // The status-dependent block (D): status 4/6 carry one extra value/string.
    // Other statuses in our data do not; consume leniently and let the decoder
    // drop an unusable update instead of aborting the poll (P3).
    if out.mask & 0x80 != 0 {
        let flag = r.byte();
        r.finish("R_STOP mask 0x80")?;
        if flag != 0 && out.status == 6 {
            r.str(512);
            r.finish("R_STOP mask 0x80 text")?;
        }
    }
    if out.mask & !0xffff != 0 {
        return Err(RecordsError::Malformed(format!(
            "R_STOP: mask bits above 0x8000 are not recovered (I; mask {:#x})",
            out.mask
        )));
    }
    Ok(out)
}

impl StopOrder {
    /// Builds the typed stop order; the client/author fields are filled by the
    /// decoder (numeric client -> account code, author = session login).
    pub(crate) fn event(&self, cat: Option<&Catalog>) -> model::StopOrder {
        let mut ev = model::StopOrder {
            transaction_id: model::TransactionId(self.stop_order_id),
            mask: self.mask,
            sec_id: self.sec_id,
            buy_sell: self.buy_sell,
            status: self.status,
            result: STOP_STATUS_RESULT.to_owned(),
            has_sec: self.has_sec,
            has_board: self.has_board,
            has_client: self.has_client,
            has_buy_sell: self.has_buy_sell,
            has_status: self.has_status,
            ..Default::default()
        };
        if let Some(cat) = cat {
            if self.has_sec
                && let Some(sec) = cat.security(self.sec_id)
            {
                ev.sec_code = sec.sec_code.clone();
            }
            if let Some(board) = cat.board(self.board_id) {
                ev.board = board.code.clone();
            }
        }
        if self.has_status {
            ev.result.clear();
        }
        ev
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::catalog::load_catalog;
    use crate::records::{TAG_STOP_ORDER, records};
    use crate::testutil::fixture;
    use crate::wire::Writer;

    // The O R_STOP fixture against stoporder-dll.xml:
    // <stoporder transactionid="1"><secid>26</secid><union></union>
    // <board>TQBR</board><seccode>SBER</seccode><client>TESTCLIEN</client>
    // <buysell>B</buysell><author>TESTLOGIN</author><status>none</status>
    // <withdrawtime>0</withdrawtime><result>{50} Статус заявки не определен.</result>
    #[test]
    fn stop_orders_match_dll() {
        let (recs, err) = records(&fixture("records/testdata/stoporder-inject.hex"));
        assert!(err.is_none(), "Records: {err:?}");
        assert!(
            recs.len() == 1 && recs[0].tag == TAG_STOP_ORDER,
            "records = {recs:?}"
        );
        let stop = parse_stop_order(&recs[0].body).unwrap();
        let catalog = load_catalog("main1-demo.hex.gz");
        let ev = stop.event(Some(&catalog));
        assert_eq!(ev.transaction_id.0, 1);
        assert_eq!(ev.sec_id, 26);
        assert_eq!(ev.board, "TQBR");
        assert_eq!(ev.sec_code, "SBER");
        assert_eq!(ev.buy_sell, b'B');
        assert_eq!(ev.status, 0, "status none");
        assert_eq!(ev.withdraw_time, 0);
        assert_eq!(ev.result, "{50} Статус заявки не определен.");
        // The numeric client id is mapped to the account code by the decoder.
        assert!(stop.has_client && stop.has_sec && stop.has_buy_sell && !stop.has_status);
        assert_eq!(ev.client, "");
        assert_eq!(ev.union, "");
    }

    // Short bodies and unrecovered mask bits are explicit errors, not silent
    // swallows.
    #[test]
    fn stop_order_negatives() {
        assert!(parse_stop_order(&[]).is_err(), "nil accepted");
        // L id=1, packed L mask=0x80 (the unrecovered status block).
        assert!(
            parse_stop_order(&[0x10, 0x08, 0x08]).is_err(),
            "mask 0x80 was accepted"
        );
        // L id=1, packed L mask=0x10000 (a bit above 0x8000).
        assert!(
            parse_stop_order(&[0x10, 0x02, 0x00, 0x10]).is_err(),
            "mask above 0x8000 was accepted"
        );
    }

    // A mask=1 record has no secid/board/client/buysell; the event must not
    // claim those absent fields (the Go render prints no <secid>, <board>,
    // <seccode>, <buysell> for it).
    #[test]
    fn stop_order_status_only_render() {
        let mut w = Writer::new();
        w.int32(1); // stop order id
        w.int32(1); // mask: status only
        w.byte(10);
        let stop = parse_stop_order(w.bytes()).unwrap();
        let ev = stop.event(None);
        assert!(!ev.has_sec && !ev.has_board && !ev.has_client && !ev.has_buy_sell);
        assert!(ev.has_status);
        assert!(ev.sec_code.is_empty() && ev.board.is_empty());
        assert_eq!(ev.buy_sell, 0);
        assert_eq!(ev.status, 10);
        assert_eq!(ev.result, "", "a known status clears the result");
    }

    // The status-dependent block is consumed, not a fatal error (P3:
    // denied/rejected updates must not abort the poll).
    #[test]
    fn stop_order_mask080_status_block() {
        let mut w = Writer::new();
        w.int32(1);
        w.int32(0x80);
        w.byte(0); // status block flag
        parse_stop_order(w.bytes()).unwrap();
    }
}
