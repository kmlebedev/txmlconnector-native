//! Port of `native/records/margin.go`.
use super::startup::StickyReader;
use super::{RecordsError, Result};

// R_SEC_MKT_PERMIT (0x0e): W secid, B val. The same record mutates the
// security flags (`Catalog::apply_mutations`) and drives the `<marketord>`
// callback and the `<marketable>` permission (margin.md, D/O). Its tag is
// `TAG_SEC_MKT_PERMIT` in `records/mod.rs`.

/// One R_SEC_MKT_PERMIT body (margin.md, D/O).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SecMktPermit {
    pub(crate) sec_id: u16,
    pub(crate) permit: bool,
}

/// Decodes R_SEC_MKT_PERMIT: W secid, B val (val != 0 = yes).
pub(crate) fn parse_sec_mkt_permit(body: &[u8]) -> Result<SecMktPermit> {
    let mut r = StickyReader::new(body);
    let sec_id = r.word();
    r.finish("R_SEC_MKT_PERMIT secid")?;
    let val = r.byte();
    r.finish("R_SEC_MKT_PERMIT permit")?;
    if r.len() > 0 {
        return Err(RecordsError::Malformed(format!(
            "R_SEC_MKT_PERMIT: {} trailing bytes",
            r.len()
        )));
    }
    Ok(SecMktPermit {
        sec_id,
        permit: val != 0,
    })
}

/// The reachable D branch of RQ_MARGIN_POS (84) (margin.md): G, G, W, W, W, G,
/// G, G, G, W, W, W, W, B, then optional G values while the flag is set. The
/// request is dead code in DLL 6.47 (O), so this parser exists only for
/// completeness of the recovered format (I for the field meanings).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg(test)]
pub(crate) struct MarginPosReply {
    pub(crate) g1: i64,
    pub(crate) g2: i64,
    pub(crate) w1: u16,
    pub(crate) w2: u16,
    pub(crate) w3: u16,
    pub(crate) g3: i64,
    pub(crate) g4: i64,
    pub(crate) g5: i64,
    pub(crate) g6: i64,
    pub(crate) w4: u16,
    pub(crate) w5: u16,
    pub(crate) w6: u16,
    pub(crate) w7: u16,
    pub(crate) b1: u8,
    pub(crate) extra: Vec<i64>,
}

/// Decodes the normal-client branch of RQ_MARGIN_POS.
#[cfg(test)]
pub(crate) fn parse_margin_pos_reply(body: &[u8]) -> Result<MarginPosReply> {
    let mut r = StickyReader::new(body);
    let mut out = MarginPosReply {
        g1: r.int64(),
        g2: r.int64(),
        w1: r.word(),
        w2: r.word(),
        w3: r.word(),
        g3: r.int64(),
        g4: r.int64(),
        g5: r.int64(),
        g6: r.int64(),
        w4: r.word(),
        w5: r.word(),
        w6: r.word(),
        w7: r.word(),
        ..Default::default()
    };
    r.finish("RQ_MARGIN_POS")?;
    out.b1 = r.byte();
    r.finish("RQ_MARGIN_POS flag")?;
    if out.b1 != 0 {
        for i in 0..7 {
            out.extra.push(r.int64());
            r.finish(&format!("RQ_MARGIN_POS G[{i}]"))?;
        }
    }
    if r.len() > 0 {
        return Err(RecordsError::Malformed(format!(
            "RQ_MARGIN_POS: {} trailing bytes (I)",
            r.len()
        )));
    }
    Ok(out)
}

/// Decodes one RQ_MARGIN_POS_LIST (85) element: 7 packed G values (margin.md;
/// the request is dead code in DLL 6.47).
#[cfg(test)]
pub(crate) fn parse_margin_pos_list_reply(body: &[u8]) -> Result<Vec<i64>> {
    let mut r = StickyReader::new(body);
    let mut out = Vec::with_capacity(7);
    for i in 0..7 {
        out.push(r.int64());
        r.finish(&format!("RQ_MARGIN_POS_LIST G[{i}]"))?;
    }
    if r.len() > 0 {
        return Err(RecordsError::Malformed(format!(
            "RQ_MARGIN_POS_LIST: {} trailing bytes (I)",
            r.len()
        )));
    }
    Ok(out)
}

/// Decodes R_SEC_RATE (0x0a): W secid then a packed L value, the price V in
/// kopecks per unit in kopecks (SBER 291.46*1*100=29146; margin.md, O/D). The
/// value is the price P of the max-buy/sell formula (task-52).
pub(crate) fn parse_sec_rate(body: &[u8]) -> Result<SecRate> {
    let mut r = StickyReader::new(body);
    let sec_id = r.word();
    r.finish("R_SEC_RATE secid")?;
    let value = r.int64();
    r.finish("R_SEC_RATE value")?;
    if r.len() > 0 {
        return Err(RecordsError::Malformed(format!(
            "R_SEC_RATE: {} trailing bytes",
            r.len()
        )));
    }
    Ok(SecRate { sec_id, value })
}

/// One R_SEC_RATE record: the lot price in kopecks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SecRate {
    pub(crate) sec_id: u16,
    pub(crate) value: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::{TAG_SEC_RATE, records};
    use crate::wire::Writer;

    // Pins the R_SEC_MKT_PERMIT (0x0e) body: W secid, B val.
    #[test]
    fn parse_sec_mkt_permit_body() {
        let mut w = Writer::new();
        w.uint16(26);
        w.byte(1);
        let permit = parse_sec_mkt_permit(w.bytes()).unwrap();
        assert!(permit.sec_id == 26 && permit.permit, "permit = {permit:?}");
        assert!(
            parse_sec_mkt_permit(&[0x00]).is_err(),
            "short body accepted"
        );
    }

    // Pins the reachable D branch of RQ_MARGIN_POS (84): G,G,W,W,W,G,G,G,G,
    // W,W,W,W,B, then optional G values while the flag is set.
    #[test]
    fn parse_margin_pos_reply_branch() {
        let mut w = Writer::new();
        w.int64(1);
        w.int64(2);
        for i in 0..3 {
            w.uint16(10 + i);
        }
        for i in 0..4 {
            w.int64(20 + i);
        }
        for i in 0..4 {
            w.uint16(30 + i);
        }
        w.byte(1);
        for i in 0..7 {
            w.int64(40 + i);
        }
        let pos = parse_margin_pos_reply(w.bytes()).unwrap();
        assert!(
            pos.g1 == 1 && pos.b1 == 1 && pos.extra.len() == 7 && pos.extra[6] == 46,
            "pos = {pos:?}"
        );
        assert_eq!((pos.w3, pos.g6, pos.w7), (12, 23, 33));
        // Flag clear: no optional values.
        let mut z = Writer::new();
        z.int64(1);
        z.int64(2);
        for _ in 0..3 {
            z.uint16(0);
        }
        for _ in 0..4 {
            z.int64(0);
        }
        for _ in 0..4 {
            z.uint16(0);
        }
        z.byte(0);
        assert!(parse_margin_pos_reply(z.bytes()).unwrap().extra.is_empty());
    }

    // Short body and trailing data are explicit errors.
    #[test]
    fn sec_mkt_permit_negatives() {
        assert!(parse_sec_mkt_permit(&[]).is_err(), "nil body accepted");
        assert!(
            parse_sec_mkt_permit(&[0x00, 0x1a]).is_err(),
            "body without the permit byte accepted"
        );
        assert!(
            parse_sec_mkt_permit(&[0x00, 0x1a, 0x01, 0xff]).is_err(),
            "trailing byte accepted"
        );
    }

    // R_SEC_RATE is W secid + packed L lot value in kopecks.
    #[test]
    fn parse_sec_rate_body() {
        let mut w = Writer::new();
        w.uint16(26);
        w.int32(29146);
        let rate = parse_sec_rate(w.bytes()).unwrap();
        assert!(rate.sec_id == 26 && rate.value == 29146, "rate = {rate:?}");
        assert!(parse_sec_rate(&[0x00]).is_err(), "short body accepted");
        let mut t = w.bytes().to_vec();
        t.push(0xff);
        assert!(parse_sec_rate(&t).is_err(), "trailing byte accepted");
    }

    // The 0x0a value can need the wide packed-L form (count 7); the splitter and
    // parse_sec_rate must consume it identically.
    #[test]
    fn sec_rate_long_packed_l() {
        let mut w = Writer::new();
        // 1<<60 cannot fit the legacy 32-bit reader: the packed L needs >4 bytes.
        w.int64(1 << 60);
        assert!(w.bytes().len() > 4, "packed L length = {}", w.bytes().len());
        let mut stream = vec![TAG_SEC_RATE, 0x00, 0x1a];
        stream.extend_from_slice(w.bytes());
        stream.extend_from_slice(&[0x18, 0x01]); // next record stays aligned
        let (recs, err) = records(&stream);
        assert!(
            err.is_none() && recs.len() == 2 && recs[1].tag == 0x18,
            "records = {recs:?}, {err:?}"
        );
        let rate = parse_sec_rate(&recs[0].body).unwrap();
        assert!(
            rate.sec_id == 26 && rate.value == 1 << 60,
            "rate = {rate:?}"
        );
    }

    #[test]
    fn parse_margin_pos_list_reply_body() {
        let mut w = Writer::new();
        for i in 0..7 {
            w.int64(i);
        }
        assert_eq!(parse_margin_pos_list_reply(w.bytes()).unwrap().len(), 7);
        let mut t = w.bytes().to_vec();
        t.push(1);
        assert!(parse_margin_pos_list_reply(&t).is_err());
    }
}
