//! Port of `native/records/order.go`.
use super::Result;
use super::startup::{StickyReader, cp1251};
use crate::model::{Decimal, Order, TransactionId};
use crate::wire;

// R_ORD_NEW (0x03) and R_ORD_MODIFY (0x10) are sized records; the DLL answers
// them with the `<orders>` callback and the body layouts are D+O (orders.md).
// Their tags are `TAG_ORDER_NEW` / `TAG_ORDER_MODIFY` in `records/mod.rs`.

/// One decoded R_ORD_NEW body plus the wire board number the catalog needs for
/// the board code.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OrderNew {
    /// Marks a body that ran out before the mask-selected reads ended or a
    /// denied order (status 4, resume block not recovered): it is skipped
    /// instead of failing the whole snapshot.
    pub(crate) short: bool,
    pub(crate) order: Order,
    pub(crate) board_id: u16,
    /// Numeric client id: the DLL drops orders of other clients (O).
    pub(crate) client_id: i64,
}

// R_ORD_NEW body mask bits (D: ReadOrderBody FUN_18039b390, the W after the
// price).
const ORDER_MASK_YIELD: u16 = 0x01; // L yield
const ORDER_MASK_VALUE: u16 = 0x02; // G value; later B + Z12 settlecode
const ORDER_MASK_WITHDRAW: u16 = 0x04; // L withdrawtime
const ORDER_MASK_08: u16 = 0x08; // L (+0x1b4), not rendered
const ORDER_MASK_10: u16 = 0x10; // L (+0x14c), B (+0x150), not rendered
const ORDER_MASK_20: u16 = 0x20; // L (+0x154), G (+0x1b8), not rendered
const ORDER_MASK_40: u16 = 0x40; // L (+0x38), not rendered
const ORDER_MASK_80: u16 = 0x80; // B (+0x161), not rendered
const ORDER_MASK_100: u16 = 0x100; // W, W, not rendered
/// D: OS_DENIED reads a resume block (not recovered).
const ORDER_STATUS_DENIED: i64 = 4;
/// D: OS_REJECTED reads a Z512 reason.
const ORDER_STATUS_REJECTED: i64 = 6;

/// Decodes one 0x03 body: L order id, then ReadOrderBody (D: FUN_18039b390),
/// whose reads depend on the W mask after the price, on the condition byte and
/// on the status:
///
/// ```text
/// W secid, W board, G client id, B buysell, B (+0xd), L price, W mask,
/// [mask&1: L yield], L quantity, Z20 brokerref, B condition,
/// [condition: L conditionvalue, L validafter, L validbefore, B within_pos, L (+0x13c)],
/// [mask&2: G value], Z12 client, L accepttime, G orderno, B status, L time,
/// L balance, Z12 (+0x1e5), L (+0x3c), [mask&2: B, Z12 settlecode],
/// [mask&4: L withdrawtime], [mask&8: L], [mask&0x10: L, B], [mask&0x20: L, G],
/// [status 4: B + resume block; status 6: Z512 result], [mask&0x40: L],
/// [mask&0x80: B], B, B, B, B, B, [B(+0x21a)=='R': L, L, L, G, G, G], B, B,
/// [mask&0x100: W, W].
/// ```
///
/// O: order-new-inject.hex (active conditional order, mask 1) and the live
/// cancelled order (S, mask 0x116) render byte-identical to the DLL; every
/// mapped field was confirmed by the field-mutation oracle (orders.md). The
/// L (+0x13c) of the condition block is read only for server protocol >= 0x3f
/// in the DLL; both known servers (PRO# 68, 78) pass, so it is always read (I).
/// A denied order (status 4) is marked short: its resume block is not
/// recovered.
pub(crate) fn parse_order_new(body: &[u8]) -> Result<OrderNew> {
    let mut out = OrderNew::default();
    let mut o = Order::default();
    let mut rd = StickyReader::new(body);
    let id = rd.int32();
    rd.finish("R_ORD_NEW order_id")?;
    o.transaction_id = TransactionId(u64::from(id as u32));
    o.sec_id = rd.word();
    out.board_id = rd.word();
    out.client_id = rd.int64();
    rd.finish("R_ORD_NEW header")?;
    o.buy_sell = rd.byte();
    rd.byte(); // +0xd, not rendered (I)
    o.price = Decimal::new(i64::from(rd.int32()), 2);
    let mask = rd.word();
    macro_rules! short {
        () => {{
            out.short = true;
            out.order = o;
            return Ok(out);
        }};
    }
    if !rd.ok() {
        short!();
    }
    if mask & ORDER_MASK_YIELD != 0 {
        o.r#yield = Decimal::new(i64::from(rd.int32()), 2);
    }
    o.quantity = i64::from(rd.int32());
    o.broker_ref = rd.str(20);
    o.condition = i64::from(rd.byte());
    if o.condition != 0 {
        o.condition_value = Decimal::new(i64::from(rd.int32()), 2);
        o.valid_after = rd.int32();
        o.valid_before = rd.int32();
        o.within_pos = rd.byte() != 0; // I: the O fixture has 1 and renders true
        rd.int32();
    }
    if mask & ORDER_MASK_VALUE != 0 {
        o.value = Decimal::new(rd.int64(), 2);
    }
    o.client = rd.str(12);
    o.accept_time = rd.int32();
    o.order_no = rd.int64() as u64;
    o.status = i64::from(rd.byte());
    o.time = rd.int32();
    o.balance = i64::from(rd.int32());
    rd.str(12);
    rd.int32();
    if mask & ORDER_MASK_VALUE != 0 {
        rd.byte();
        o.settle_code = rd.str(12);
    }
    if mask & ORDER_MASK_WITHDRAW != 0 {
        o.withdraw_time = rd.int32();
    }
    if mask & ORDER_MASK_08 != 0 {
        rd.int32();
    }
    if mask & ORDER_MASK_10 != 0 {
        rd.int32();
        rd.byte();
    }
    if mask & ORDER_MASK_20 != 0 {
        rd.int32();
        rd.int64();
    }
    match o.status {
        ORDER_STATUS_DENIED => short!(),
        ORDER_STATUS_REJECTED => o.result = rd.str(512),
        _ => {}
    }
    if mask & ORDER_MASK_40 != 0 {
        rd.int32();
    }
    if mask & ORDER_MASK_80 != 0 {
        rd.byte();
    }
    for _ in 0..4 {
        rd.byte();
    }
    if rd.byte() == b'R' {
        rd.int32();
        rd.int32();
        rd.int32();
        rd.int64();
        rd.int64();
        rd.int64();
    }
    rd.byte();
    rd.byte();
    if mask & ORDER_MASK_100 != 0 {
        rd.word();
        rd.word();
    }
    if !rd.ok() {
        short!();
    }
    out.order = o;
    Ok(out)
}

/// One field patch of an R_ORD_MODIFY, applied in mask order.
#[derive(Clone, Debug, PartialEq)]
enum OrderPatch {
    Status(u8),
    OrderNo(i64),
    Price(i32),
    Quantity(i32),
    Balance(i32),
    ConditionValue(i32),
    BrokerRef(String),
    ValidAfter(i32),
    ValidBefore(i32),
}

/// One decoded R_ORD_MODIFY: the target transaction id and the patch to apply
/// to the stored order (the Go `Apply` closure).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OrderModify {
    /// Marks a body whose mask-selected fields ran out; the update is skipped
    /// instead of failing the load (I).
    pub(crate) short: bool,
    pub(crate) transaction_id: u64,
    patches: Vec<OrderPatch>,
}

impl OrderModify {
    /// Applies the patch to a stored order. Does nothing for a `short` update.
    pub(crate) fn apply(&self, o: &mut Order) {
        if self.short {
            return;
        }
        for p in &self.patches {
            match p {
                OrderPatch::Status(s) => {
                    o.status = i64::from(*s);
                    o.result = order_status_result(i64::from(*s)).to_owned();
                }
                OrderPatch::OrderNo(v) => o.order_no = *v as u64,
                OrderPatch::Price(v) => o.price = Decimal::new(i64::from(*v), 2),
                OrderPatch::Quantity(v) => o.quantity = i64::from(*v),
                OrderPatch::Balance(v) => o.balance = i64::from(*v),
                OrderPatch::ConditionValue(v) => o.condition_value = Decimal::new(i64::from(*v), 2),
                OrderPatch::BrokerRef(v) => o.broker_ref = v.clone(),
                OrderPatch::ValidAfter(v) => o.valid_after = *v,
                OrderPatch::ValidBefore(v) => o.valid_before = *v,
            }
        }
    }
}

/// The DLL `<result>` text per status; only the disabled case is
/// oracle-proven, the rest is I.
fn order_status_result(status: i64) -> &'static str {
    if status == 2 {
        "{37} Заявка отменена"
    } else {
        ""
    }
}

/// Decodes one 0x10 body: L order id, BE32 mask, then the fields selected by
/// the mask (D). Only the status branch is proven live; the other branches are
/// applied by the D order (price/quantity/balance/... are I) so a valid update
/// never aborts the poll. A body that runs out yields `short` instead of an
/// error.
pub(crate) fn parse_order_modify(body: &[u8]) -> Result<OrderModify> {
    let mut out = OrderModify::default();
    if !read_order_modify(body, &mut out) {
        out.short = true;
    }
    Ok(out)
}

/// Reads the modify body into `out`; false when it ran out or is unusable.
fn read_order_modify(body: &[u8], out: &mut OrderModify) -> bool {
    let mut r = wire::Reader::new(body);
    let Ok(id) = r.int32() else { return false };
    let Ok(mask_bytes) = r.raw(4) else {
        return false;
    };
    let mask = u32::from_be_bytes([mask_bytes[0], mask_bytes[1], mask_bytes[2], mask_bytes[3]]);
    if mask & !0x7ff != 0 {
        return false;
    }
    out.transaction_id = u64::from(id as u32);
    macro_rules! rd {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(_) => return false,
            }
        };
    }
    if mask & 1 != 0 {
        out.patches.push(OrderPatch::Status(rd!(r.byte())));
    }
    if mask & 2 != 0 {
        out.patches.push(OrderPatch::OrderNo(rd!(r.int64())));
    }
    if mask & 4 != 0 {
        out.patches.push(OrderPatch::Price(rd!(r.int32())));
    }
    if mask & 8 != 0 {
        out.patches.push(OrderPatch::Quantity(rd!(r.int32())));
    }
    if mask & 0x10 != 0 {
        out.patches.push(OrderPatch::Balance(rd!(r.int32())));
    }
    if mask & 0x20 != 0 {
        out.patches.push(OrderPatch::ConditionValue(rd!(r.int32())));
    }
    if mask & 0x40 != 0 {
        let v = rd!(r.string_bytes(12));
        out.patches.push(OrderPatch::BrokerRef(cp1251(v)));
    }
    if mask & 0x80 != 0 {
        out.patches.push(OrderPatch::ValidAfter(rd!(r.int32())));
    }
    if mask & 0x100 != 0 {
        out.patches.push(OrderPatch::ValidBefore(rd!(r.int32())));
    }
    if mask & 0x200 != 0 {
        rd!(r.int32()); // maxcomission, not rendered yet (I)
    }
    if mask & 0x400 != 0 {
        // Status-dependent special block (D): a B flag and, when set, a Z512
        // string. It is a valid record, not an error; the content is I.
        let flag = rd!(r.byte());
        if flag != 0 {
            rd!(r.string_bytes(512));
        }
    }
    if r.len() > 0 {
        let n = r.len();
        rd!(r.raw(n));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Decimal;
    use crate::records::catalog::load_catalog;
    use crate::records::{TAG_ORDER_MODIFY, TAG_ORDER_NEW, records};
    use crate::testutil::fixture;
    use crate::wire::Writer;

    // The O order fixtures against order-new-dll.xml and order-modify-dll.xml:
    // the new order callback and the modified (status disabled + result text)
    // callback. The XML renderer is covered by golden (Task 18); here the
    // typed fields are checked against the values of that XML.
    #[test]
    fn orders_match_dll() {
        let catalog = load_catalog("main1-demo.hex.gz");
        let (recs, err) = records(&fixture("records/testdata/order-new-inject.hex"));
        assert!(err.is_none(), "Records new: {err:?}");
        assert!(
            recs.len() == 1 && recs[0].tag == TAG_ORDER_NEW,
            "new records = {recs:?}"
        );
        let parsed = parse_order_new(&recs[0].body).unwrap();
        assert!(!parsed.short);
        let mut order = parsed.order.clone();
        order.sec_code = catalog.security(order.sec_id).unwrap().sec_code.clone();
        order.board = catalog.board(parsed.board_id).unwrap().code.clone();
        // <order transactionid="1"><orderno>4242</orderno><secid>26</secid>
        // <union></union><board>TQBR</board><seccode>SBER</seccode>
        // <status>watching</status><buysell>B</buysell><time>00:00:11</time>
        // <accepttime>00:16:39</accepttime><brokerref>TESTCLIEN</brokerref>
        // <value>0.0</value><settlecode></settlecode><balance>1</balance>
        // <price>100.0</price><quantity>333</quantity><hidden>0</hidden>
        // <yield>5.55</yield><withdrawtime>0</withdrawtime>
        // <condition>Bid</condition><conditionvalue>0.07</conditionvalue>
        // <validafter>00:00:08</validafter><validbefore>00:00:09</validbefore>
        // <within_pos>true</within_pos><result></result>
        assert_eq!(order.transaction_id.0, 1);
        assert_eq!(order.order_no, 4242);
        assert_eq!(order.sec_id, 26);
        assert_eq!(order.board, "TQBR");
        assert_eq!(order.sec_code, "SBER");
        assert_eq!(order.status, 1, "watching");
        assert_eq!(order.buy_sell, b'B');
        assert_eq!(order.time, 11);
        assert_eq!(order.accept_time, 16 * 60 + 39);
        assert_eq!(order.broker_ref, "TESTCLIEN");
        assert_eq!(
            order.value,
            Decimal::default(),
            "<value>0.0</value>: mask&2 clear"
        );
        assert_eq!(order.settle_code, "");
        assert_eq!(order.balance, 1);
        assert_eq!(order.price, Decimal::new(10000, 2));
        assert_eq!(order.quantity, 333);
        assert_eq!(order.hidden, 0);
        assert_eq!(order.r#yield, Decimal::new(555, 2));
        assert_eq!(order.withdraw_time, 0);
        assert_eq!(order.condition, 1, "Bid");
        assert_eq!(order.condition_value, Decimal::new(7, 2));
        assert_eq!(order.valid_after, 8);
        assert_eq!(order.valid_before, 9);
        assert!(order.within_pos);
        assert_eq!(order.result, "");

        // Apply the 0x10 modification to the stored order.
        let (mod_recs, err) = records(&fixture("records/testdata/order-modify-inject.hex"));
        assert!(err.is_none(), "Records modify: {err:?}");
        assert!(
            mod_recs.len() == 2
                && mod_recs[0].tag == TAG_ORDER_NEW
                && mod_recs[1].tag == TAG_ORDER_MODIFY,
            "modify records = {mod_recs:?}"
        );
        let mod_new = parse_order_new(&mod_recs[0].body).unwrap();
        let mut updated = mod_new.order;
        let m = parse_order_modify(&mod_recs[1].body).unwrap();
        assert!(!m.short);
        assert_eq!(m.transaction_id, updated.transaction_id.0);
        m.apply(&mut updated);
        // order-modify-dll.xml differs from the new order by the status and the result.
        assert_eq!(updated.status, 2, "disabled");
        assert_eq!(updated.result, "{37} Заявка отменена");
        assert_eq!(updated.transaction_id, order.transaction_id);
        assert_eq!(updated.order_no, 4242);
        assert_eq!(updated.price, order.price);
        assert_eq!(updated.quantity, 333);
        assert_eq!(updated.balance, 1);
        assert_eq!(updated.condition_value, Decimal::new(7, 2));
        assert_eq!(updated.broker_ref, "TESTCLIEN");
    }

    // Applies the mask branches to a stored order (I for the field mapping,
    // status is O) and never aborts the poll.
    #[test]
    fn order_modify_mask_fields() {
        let mut w = Writer::new();
        w.int32(1); // order id
        let mask: u32 = 1 | 4 | 8 | 0x10 | 0x40 | 0x400;
        w.raw(&mask.to_be_bytes());
        w.byte(2); // status
        w.int32(12345); // price
        w.int32(7); // quantity
        w.int32(9); // balance
        w.string("REF", 12);
        w.byte(0); // special block flag
        let m = parse_order_modify(w.bytes()).unwrap();
        let mut order = crate::model::Order {
            transaction_id: TransactionId(1),
            ..Default::default()
        };
        m.apply(&mut order);
        assert!(
            order.status == 2
                && order.price.units == 12345
                && order.quantity == 7
                && order.balance == 9
                && order.broker_ref == "REF",
            "applied order = {order:?}"
        );
    }

    // The negative path.
    #[test]
    fn order_parse_short_bodies() {
        assert!(
            parse_order_new(&[]).is_err(),
            "ParseOrderNew(nil) did not fail"
        );
        assert!(
            parse_order_new(&[0x10]).is_err(),
            "ParseOrderNew(short) did not fail"
        );
        // Short modify bodies are skipped (short=true) instead of aborting the
        // live load; malformed bodies may also keep the old error.
        if let Ok(out) = parse_order_modify(&[]) {
            assert!(
                out.short,
                "ParseOrderModify(nil) neither failed nor marked short"
            );
        }
        if let Ok(out) = parse_order_modify(&[0x10, 0x00, 0x00]) {
            assert!(
                out.short,
                "ParseOrderModify(short mask) neither failed nor marked short"
            );
        }
        // A mask bit above 0x7ff is skipped as short too.
        let mut w = Writer::new();
        w.int32(1);
        w.raw(&0x800u32.to_be_bytes());
        assert!(parse_order_modify(w.bytes()).unwrap().short);
    }

    fn cancelled_live_body() -> Vec<u8> {
        fixture("records/testdata/order-short-cancelled-live.hex")
    }

    // The cancelled live body (status 9, mask 0x116) used to be skipped as
    // short by the linear 52-read parser; the mask-driven D layout reads it
    // completely.
    #[test]
    fn order_short_cancelled_live() {
        let out = parse_order_new(&cancelled_live_body()).unwrap();
        assert!(
            !out.short && out.order.status == 9,
            "cancelled order = {out:?}"
        );
    }

    // A cancelled order of the load snapshot (S: demo, 2026-11-05) is a full
    // R_ORD_NEW body whose W mask (0x116) selects value/settlecode (2),
    // withdrawtime (4), the 0x10 pair and the 0x100 words (D: ReadOrderBody
    // FUN_18039b390). order-final-cancelled-dll.xml: transactionid 60, orderno
    // 9480158, SBER/TQBR, cancelled, time 05.11.2026 10:12:39 (1793873559),
    // value 284.62, settlecode Y1, balance 1, price 284.62, quantity 1, hidden
    // 0, yield 0.0, withdrawtime 05.11.2026 10:12:44 (1793873564), condition
    // None, within_pos false, no accepttime/validafter/validbefore.
    #[test]
    fn order_final_cancelled_live_matches_dll() {
        let catalog = load_catalog("main1-demo.hex.gz");
        let parsed = parse_order_new(&cancelled_live_body()).unwrap();
        assert!(!parsed.short, "cancelled order body must parse fully");
        let mut o = parsed.order.clone();
        assert!(
            o.status == 9
                && o.order_no == 9480158
                && o.quantity == 1
                && o.balance == 1
                && o.value == Decimal::new(28462, 2)
                && o.settle_code == "Y1"
                && o.broker_ref.is_empty()
                && o.time == 1793873559
                && o.withdraw_time == 1793873564
                && o.condition == 0
                && parsed.client_id == 4096,
            "order = {o:?} client id {}",
            parsed.client_id
        );
        o.sec_code = catalog.security(o.sec_id).unwrap().sec_code.clone();
        o.board = catalog.board(parsed.board_id).unwrap().code.clone();
        assert_eq!(o.transaction_id.0, 60);
        assert_eq!(o.sec_id, 26);
        assert_eq!((o.board.as_str(), o.sec_code.as_str()), ("TQBR", "SBER"));
        assert_eq!(o.buy_sell, b'B');
        assert_eq!(o.price, Decimal::new(28462, 2));
        assert_eq!(o.hidden, 0);
        assert_eq!(o.r#yield, Decimal::default(), "mask&1 clear");
        assert!(!o.within_pos);
        assert_eq!(o.result, "");
        assert_eq!((o.accept_time, o.valid_after, o.valid_before), (0, 0, 0));
    }

    // R8: the Z20 broker reference and the Z512 reject reason are cp1251.
    #[test]
    fn order_new_cp1251_broker_ref() {
        let mut w = Writer::new();
        w.int32(7); // order id
        w.uint16(26);
        w.uint16(37);
        w.int64(4096);
        w.byte(b'B');
        w.byte(0);
        w.int32(100); // price
        w.uint16(0); // mask
        w.int32(3); // quantity
        w.string_bytes(&[0xcf, 0xf0, 0xe8, 0xe2], 20); // brokerref, cp1251 "Прив"
        w.byte(0); // condition
        w.string("CL", 12);
        w.int32(0); // accepttime
        w.int64(5); // orderno
        w.byte(6); // status rejected
        w.int32(0); // time
        w.int32(0); // balance
        w.string("", 12);
        w.int32(0);
        w.string_bytes(&[0xce, 0xf8], 512); // result "Ош"
        for _ in 0..4 {
            w.byte(0);
        }
        w.byte(0); // not 'R'
        w.byte(0);
        w.byte(0);
        let out = parse_order_new(w.bytes()).unwrap();
        assert!(!out.short, "{out:?}");
        assert_eq!(out.order.broker_ref, "Прив");
        assert_eq!(out.order.result, "Ош");
        assert_eq!(out.order.status, 6);
    }
}
