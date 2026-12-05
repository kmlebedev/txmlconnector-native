//! Port of `native/records/clienttrade.go`.
use super::catalog::Catalog;
use super::startup::StickyReader;
use super::{RecordsError, Result};
use crate::model::{self, Decimal};

// R_TRD (0x04), the client `<trades>` record (sized): `TAG_CLIENT_TRADE` in
// `records/mod.rs`.

/// One decoded R_TRD body: the D layout of FUN_1803c6990 with the
/// oracle-confirmed fields rendered by `<trades>` (orders.md).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ClientTrade {
    pub(crate) sec_id: u16,
    pub(crate) board_id: u16,
    pub(crate) client_id: i64,
    pub(crate) trade_type: u8,
    pub(crate) trade_no: u64,
    pub(crate) order_no: u64,
    pub(crate) time: i32,
    pub(crate) price: i64,
    pub(crate) mask: u16,
    pub(crate) quantity: i64,
    pub(crate) value: i64,
    pub(crate) comission: i64,
    pub(crate) broker_ref: String,
    pub(crate) settle_code: String,
    pub(crate) buy_sell: u8,
    pub(crate) accrued: f64,
    pub(crate) bypass: u8,
}

/// Decodes one R_TRD body. The mask-selected block is consumed from its D
/// types to keep the record aligned; the fields it carries are not rendered by
/// the oracle-confirmed XML yet (I).
pub(crate) fn parse_client_trade(body: &[u8]) -> Result<ClientTrade> {
    let mut t = ClientTrade::default();
    let mut r = StickyReader::new(body);
    t.sec_id = r.word();
    r.finish("R_TRD secid")?;
    t.board_id = r.word();
    r.finish("R_TRD board")?;
    t.client_id = r.int64();
    r.finish("R_TRD client id")?;
    t.trade_type = r.byte();
    r.finish("R_TRD tradetype")?;
    t.trade_no = r.int64() as u64;
    r.finish("R_TRD tradeno")?;
    t.order_no = r.int64() as u64;
    r.finish("R_TRD orderno")?;
    t.time = r.int32();
    r.finish("R_TRD time")?;
    r.byte();
    r.finish("R_TRD byte")?;
    r.str(20);
    r.finish("R_TRD seccode")?;
    t.price = i64::from(r.int32());
    r.finish("R_TRD price")?;
    let mask = r.word();
    r.finish("R_TRD mask")?;
    t.mask = mask;
    if mask & !0x1ff != 0 {
        // The D mask fields cover bits 1..0x100; a higher bit would leave the
        // body misaligned, so fail explicitly instead of silently misparsing.
        return Err(RecordsError::Malformed(format!(
            "R_TRD: unknown mask bits {:#x} (I)",
            mask & !0x1ff
        )));
    }
    // Mask-selected values (types per orders.md); they are not rendered by the
    // oracle-confirmed XML yet (I), but a valid record must never abort the poll.
    for bit in [0x1u16, 0x2, 0x4, 0x8, 0x10, 0x20, 0x40] {
        if mask & bit == 0 {
            continue;
        }
        match bit {
            0x1 => {
                r.int32();
                r.int64();
                r.int64();
            }
            0x2 => {
                for _ in 0..3 {
                    r.int32();
                }
            }
            0x4 => {
                for _ in 0..3 {
                    r.int32();
                }
                for _ in 0..3 {
                    r.int64();
                }
                for _ in 0..4 {
                    r.int32();
                }
                r.byte();
            }
            0x8 => {
                r.int32();
                r.int32();
                r.int64();
            }
            0x10 => {
                r.word();
                r.int64();
            }
            0x20 => {
                r.int32();
            }
            _ => {
                r.byte(); // 0x40
            }
        }
        r.finish(&format!("R_TRD mask {bit:#x}"))?;
    }
    t.quantity = r.int64();
    r.finish("R_TRD quantity")?;
    t.value = r.int64();
    r.finish("R_TRD value")?;
    t.comission = r.int64();
    r.finish("R_TRD comission")?;
    t.broker_ref = r.str(12);
    r.finish("R_TRD brokerref")?;
    t.settle_code = r.str(12);
    r.finish("R_TRD settlecode")?;
    t.buy_sell = r.byte();
    r.finish("R_TRD buysell")?;
    r.byte();
    r.finish("R_TRD")?;
    r.byte();
    r.finish("R_TRD")?;
    let raw = r.raw(8);
    r.finish("R_TRD double")?;
    if let Some(raw) = raw {
        t.accrued = f64::from_le_bytes(raw.try_into().expect("8 bytes"));
    }
    t.bypass = r.byte();
    r.finish("R_TRD bypass")?;
    r.int64();
    r.finish("R_TRD")?;
    if mask & 0x80 != 0 {
        r.word();
        r.finish("R_TRD mask 0x80")?;
    }
    if mask & 0x100 != 0 {
        r.str(12);
        r.finish("R_TRD mask 0x100")?;
    }
    if r.len() > 0 {
        let n = r.len();
        r.raw(n);
        r.finish("R_TRD tail")?;
    }
    Ok(t)
}

impl ClientTrade {
    /// Builds the typed client trade; the board code and the secid->seccode
    /// mapping come from the catalog, the client code is filled by the decoder
    /// from the account store.
    pub(crate) fn event(&self, cat: Option<&Catalog>) -> model::ClientTrade {
        let mut ev = model::ClientTrade {
            sec_id: self.sec_id,
            trade_no: self.trade_no,
            order_no: self.order_no,
            broker_ref: self.broker_ref.clone(),
            settle_code: self.settle_code.clone(),
            trade_type: self.trade_type,
            buy_sell: self.buy_sell,
            time: i64::from(self.time),
            price: Decimal::new(self.price, 2),
            value: Decimal::new(self.value, 2),
            comission: Decimal::new(self.comission, 2),
            quantity: self.quantity,
            items: self.quantity,
            // P2: no wire field for currentpos was recovered (the oracle value
            // equals -quantity by coincidence); keep 0 instead of fabricating (I).
            current_pos: 0,
            r#yield: Decimal::default(),
            accrued_int: Decimal::new((self.accrued * 100.0).round() as i64, 2),
            bypass: self.bypass,
            ..Default::default()
        };
        if let Some(cat) = cat {
            if let Some(sec) = cat.security(self.sec_id) {
                ev.sec_code = sec.sec_code.clone();
            }
            if let Some(board) = cat.board(self.board_id) {
                ev.board = board.code.clone();
            }
        }
        ev
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Decimal;
    use crate::records::catalog::load_catalog;
    use crate::records::{RecordsError, TAG_CLIENT_TRADE, records};
    use crate::testutil::fixture;
    use crate::wire::{Reader, Writer};

    fn trade_fixture() -> Vec<u8> {
        fixture("records/testdata/trade-inject.hex")
    }

    fn trade_body() -> Vec<u8> {
        let (recs, err) = records(&trade_fixture());
        assert!(err.is_none() && recs.len() == 1, "trade fixture: {err:?}");
        recs[0].body.clone()
    }

    /// Walks the fixed body prefix up to the mask and returns its offset.
    fn mask_offset(body: &[u8]) -> usize {
        let mut rd = Reader::new(body);
        rd.uint16().unwrap();
        rd.uint16().unwrap();
        rd.int64().unwrap();
        rd.byte().unwrap();
        rd.int64().unwrap();
        rd.int64().unwrap();
        rd.int32().unwrap();
        rd.byte().unwrap();
        rd.string_bytes(20).unwrap();
        rd.int32().unwrap();
        body.len() - rd.len()
    }

    // The O R_TRD fixture against trade-dll.xml:
    // <trade><secid>26</secid><tradeno>2222</tradeno><orderno>3333</orderno>
    // <board>TQBR</board><seccode>SBER</seccode><client>TESTCLIEN</client>
    // <buysell></buysell><union></union><time>02:46:40</time>
    // <brokerref>TESTCLIEN</brokerref><value>55.55</value>
    // <comission>66.66</comission><price>0.01</price><quantity>4444</quantity>
    // <items>4444</items><yield>0.0</yield><currentpos>-4444</currentpos>
    // <accruedint>0.0</accruedint><tradetype>B</tradetype>
    // <settlecode>TESTCLIEN</settlecode><bypass>1</bypass></trade>
    #[test]
    fn client_trades_match_dll() {
        let (recs, err) = records(&trade_fixture());
        assert!(err.is_none(), "Records: {err:?}");
        assert!(
            recs.len() == 1 && recs[0].tag == TAG_CLIENT_TRADE,
            "records = {recs:?}"
        );
        let trade = parse_client_trade(&recs[0].body).unwrap();
        let catalog = load_catalog("main1-demo.hex.gz");
        let ev = trade.event(Some(&catalog));
        assert_eq!(ev.sec_id, 26);
        assert_eq!(ev.trade_no, 2222);
        assert_eq!(ev.order_no, 3333);
        assert_eq!(ev.board, "TQBR");
        assert_eq!(ev.sec_code, "SBER");
        assert_eq!(
            ev.buy_sell, 1,
            "the DLL prints the raw byte \\x01 in <buysell>"
        );
        assert_eq!(ev.time, 10000, "02:46:40");
        assert_eq!(ev.broker_ref, "TESTCLIEN");
        assert_eq!(ev.value, Decimal::new(5555, 2));
        assert_eq!(ev.comission, Decimal::new(6666, 2));
        assert_eq!(ev.price, Decimal::new(1, 2));
        assert_eq!(ev.quantity, 4444);
        assert_eq!(ev.items, 4444);
        assert_eq!(ev.r#yield, Decimal::default());
        // P2: the DLL oracle printed currentpos=-4444 (= -quantity), but no
        // wire field was recovered for it; the native event keeps 0 instead of
        // fabricating (I).
        assert_eq!(ev.current_pos, 0);
        assert_eq!(ev.accrued_int, Decimal::new(0, 2));
        assert_eq!(ev.trade_type, b'B');
        assert_eq!(ev.settle_code, "TESTCLIEN");
        assert_eq!(ev.bypass, 1);
        // The decoder maps the numeric client id through the account store.
        assert_eq!(ev.client, "");
    }

    #[test]
    fn client_trade_short_body() {
        let short = |e: RecordsError| e.to_string().contains("short buffer");
        assert!(short(parse_client_trade(&[]).unwrap_err()));
        assert!(short(parse_client_trade(&[0x00, 0x1a]).unwrap_err()));
    }

    // A valid trade with mask bits set is parsed (consumed by D types) and
    // never aborts the poll.
    #[test]
    fn client_trade_masked_record() {
        let body = trade_body();
        let mi = mask_offset(&body);
        let mut w = Writer::new();
        w.raw(&body[..mi]);
        w.uint16(1); // mask & 1
        w.int32(5); // L
        w.int64(6); // G
        w.int64(7); // G
        w.raw(&body[mi + 2..]);
        let parsed = parse_client_trade(w.bytes()).unwrap();
        assert!(
            parsed.mask == 1 && parsed.quantity == 4444,
            "parsed = {parsed:?}"
        );
    }

    // The D double is rendered, not hardcoded 0.0.
    #[test]
    fn client_trade_nonzero_accrued() {
        let mut body = trade_body();
        let mut rd = Reader::new(&body);
        for _ in 0..2 {
            rd.uint16().unwrap();
        }
        rd.int64().unwrap();
        rd.byte().unwrap();
        rd.int64().unwrap();
        rd.int64().unwrap();
        rd.int32().unwrap();
        rd.byte().unwrap();
        rd.string_bytes(20).unwrap();
        rd.int32().unwrap();
        rd.uint16().unwrap(); // mask (0)
        rd.int64().unwrap(); // quantity
        rd.int64().unwrap(); // value
        rd.int64().unwrap(); // comission
        rd.string_bytes(12).unwrap();
        rd.string_bytes(12).unwrap();
        rd.raw(3).unwrap(); // B,B,B
        let di = body.len() - rd.len();
        body[di..di + 8].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0xf8, 0x3f]); // 1.5
        let parsed = parse_client_trade(&body).unwrap();
        let ev = parsed.event(None);
        assert_eq!(ev.accrued_int, Decimal::new(150, 2));
    }

    // A mask bit outside the recovered 0x1ff set must fail explicitly, not
    // shift the body silently.
    #[test]
    fn client_trade_unknown_mask_bits() {
        let body = trade_body();
        let mi = mask_offset(&body);
        let mut w = Writer::new();
        w.raw(&body[..mi]);
        w.uint16(0x200); // unrecovered bit
        w.raw(&body[mi + 2..]);
        assert!(
            parse_client_trade(w.bytes()).is_err(),
            "unknown mask bit accepted"
        );
    }
}
