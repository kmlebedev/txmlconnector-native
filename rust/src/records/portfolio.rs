//! Port of `native/records/portfolio.go`.
use super::RecordsError;
use super::Result;
use super::startup::StickyReader;
use crate::model::{MarginPos, PortfolioTPlus};

/// Decodes the preliminary RQ_FOND_PORTFOLIO (86) reply: 2 packed-G + 7 W (D,
/// portfolios.md; the field meanings are I).
pub(crate) fn parse_fond_portfolio(payload: &[u8]) -> Result<PortfolioTPlus> {
    let mut out = PortfolioTPlus::default();
    let mut r = StickyReader::new(payload);
    for (i, g) in out.raw_g.iter_mut().enumerate() {
        *g = r.int64();
        r.finish(&format!("RQ_FOND_PORTFOLIO G[{i}]"))?;
    }
    for (i, w) in out.raw_w.iter_mut().enumerate() {
        *w = r.word();
        r.finish(&format!("RQ_FOND_PORTFOLIO W[{i}]"))?;
    }
    if r.len() > 0 {
        return Err(RecordsError::Malformed(format!(
            "RQ_FOND_PORTFOLIO: {} trailing bytes (layout is I)",
            r.len()
        )));
    }
    Ok(out)
}

/// Decodes RQ_MARGIN_POS_LIST (85): 7 packed-G (D, I).
pub(crate) fn parse_margin_pos_list(payload: &[u8]) -> Result<Vec<i64>> {
    let mut r = StickyReader::new(payload);
    let mut out = Vec::with_capacity(7);
    for i in 0..7 {
        out.push(r.int64());
        r.finish(&format!("RQ_MARGIN_POS_LIST G[{i}]"))?;
    }
    if r.len() > 0 {
        return Err(RecordsError::Malformed(format!(
            "RQ_MARGIN_POS_LIST: {} trailing bytes (layout is I)",
            r.len()
        )));
    }
    Ok(out)
}

/// Decodes the preliminary RQ_MARGIN_POS (84) reply: the D field sequence
/// (G,G,W,W,W,G,G,G,G,W,W,W,W,B,G,G,G,G + tail) whose meanings are I.
pub(crate) fn parse_margin_pos(payload: &[u8]) -> Result<MarginPos> {
    let mut out = MarginPos::default();
    let mut r = StickyReader::new(payload);
    out.g1 = r.int64();
    out.g2 = r.int64();
    out.w1 = r.word();
    out.w2 = r.word();
    out.w3 = r.word();
    out.g3 = r.int64();
    out.g4 = r.int64();
    out.g5 = r.int64();
    out.g6 = r.int64();
    out.w4 = r.word();
    out.w5 = r.word();
    out.w6 = r.word();
    out.w7 = r.word();
    out.b1 = r.byte();
    out.g7 = r.int64();
    out.g8 = r.int64();
    out.g9 = r.int64();
    // Go checks every field read one by one; the sticky error carries the
    // same first failure.
    r.finish("RQ_MARGIN_POS")?;
    if r.len() > 0 {
        let n = r.len();
        out.raw_tail = r.raw(n).map(<[u8]>::to_vec).unwrap_or_default();
        r.finish("RQ_MARGIN_POS tail")?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Writer;

    // Pins the preliminary D layout of the RQ_FOND_PORTFOLIO (86) reply: 2
    // packed-G + 7 W (docs/protocol/portfolios.md, I; the field meanings are
    // not recovered).
    #[test]
    fn parse_fond_portfolio_preliminary() {
        let mut w = Writer::new();
        w.int64(11);
        w.int64(22);
        for i in 0..7 {
            w.uint16(100 + i);
        }
        let port = parse_fond_portfolio(w.bytes()).unwrap();
        assert_eq!(port.raw_g, [11, 22]);
        for (i, w) in port.raw_w.iter().enumerate() {
            assert_eq!(*w, 100 + i as u16, "raw_w[{i}]");
        }
        // Trailing bytes are an explicit error.
        let mut t = w.bytes().to_vec();
        t.push(0);
        assert!(parse_fond_portfolio(&t).is_err());
    }

    // Pins 85 = 7 x packed-G (D, I).
    #[test]
    fn parse_margin_pos_list() {
        let mut w = Writer::new();
        for i in 0..7 {
            w.int64((i + 1) * 10);
        }
        let values = super::parse_margin_pos_list(w.bytes()).unwrap();
        assert!(values.len() == 7 && values[6] == 70, "values = {values:?}");
    }

    // Pins the ~19 preliminary fields of the RQ_MARGIN_POS (84) reply (D; the
    // field meanings are I).
    #[test]
    fn parse_margin_pos_preliminary() {
        let mut w = Writer::new();
        w.int64(1); // G+8
        w.int64(2); // G+0x10
        w.uint16(3); // W+0x18
        w.uint16(4); // W+0x40
        w.uint16(5); // W+0x1a
        w.int64(6); // G+0x20
        w.int64(7); // G+0x28
        w.int64(8); // G+0x30
        w.int64(9); // G+0x38
        w.uint16(10);
        w.uint16(11);
        w.uint16(12);
        w.uint16(13);
        w.byte(14); // B+0x88
        w.int64(15);
        w.int64(16);
        w.int64(17);
        w.raw(&[19, 20]);
        let pos = parse_margin_pos(w.bytes()).unwrap();
        assert!(
            pos.g1 == 1 && pos.g9 == 17 && pos.raw_tail.len() == 2,
            "pos = {pos:?}"
        );
        assert_eq!((pos.w1, pos.w7, pos.b1, pos.g6), (3, 13, 14, 9));
    }
}
