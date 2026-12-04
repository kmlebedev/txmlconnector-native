//! Port of `native/records/ticks.go`: RQ_MAIN 0x5a TICK (S: ticks arrive as
//! RQ_MAIN records, not RQ_TICKS) and the RQ_TICKS reply.

use super::{Catalog, Result, malformed};
use crate::model::{self, Decimal, Symbol, Timestamp};
use crate::wire::Reader;

/// RQ_MAIN 0x5a TICK.
pub(crate) const TAG_TICK: u8 = 0x5a;

/// One RQ_MAIN TICK body (S + D, history.md): W secid, W board, G tradeno, L
/// time, L price, L quantity, B period, B buysell, L X, L Y, repeated until W
/// secid == 0xffff. tradeno/time are cumulative deltas.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TickRecord {
    pub(crate) sec_id: u16,
    pub(crate) board: u16,
    pub(crate) trade_no: i64,
    pub(crate) time: i64,
    pub(crate) price: i64,
    pub(crate) volume: i64,
    pub(crate) period: u8,
    pub(crate) buy_sell: u8,
    pub(crate) x: i64,
    pub(crate) y: i64,
}

/// Consumes one 0x5a body from the splitter reader.
pub(crate) fn skip_tick_record(r: &mut Reader<'_>) -> Result<()> {
    read_ticks(r).map(|_| ())
}

fn read_ticks(r: &mut Reader<'_>) -> Result<Vec<TickRecord>> {
    let mut out = Vec::with_capacity(4);
    loop {
        let sec_id = r.uint16().map_err(|e| malformed("TICK secid", e))?;
        if sec_id == 0xffff {
            return Ok(out);
        }
        let board = r.uint16().map_err(|e| malformed("TICK board", e))?;
        let trade_no = r.int64().map_err(|e| malformed("TICK tradeno", e))?;
        let time = r.int32().map_err(|e| malformed("TICK time", e))?;
        let price = r.int32().map_err(|e| malformed("TICK price", e))?;
        let volume = r.int32().map_err(|e| malformed("TICK quantity", e))?;
        let period = r.byte().map_err(|e| malformed("TICK period", e))?;
        let buy_sell = r.byte().map_err(|e| malformed("TICK buysell", e))?;
        let x = r.int32().map_err(|e| malformed("TICK X", e))?;
        let y = r.int32().map_err(|e| malformed("TICK Y", e))?;
        out.push(TickRecord {
            sec_id,
            board,
            trade_no,
            time: i64::from(time),
            price: i64::from(price),
            volume: i64::from(volume),
            period,
            buy_sell,
            x: i64::from(x),
            y: i64::from(y),
        });
    }
}

/// Decodes one RQ_MAIN 0x5a body.
pub(crate) fn parse_tick_record(body: &[u8]) -> Result<Vec<TickRecord>> {
    let mut r = Reader::new(body);
    let out = read_ticks(&mut r)?;
    if r.len() > 0 {
        return Err(super::RecordsError::Malformed(format!(
            "TICK: {} trailing bytes",
            r.len()
        )));
    }
    Ok(out)
}

/// One decoded tick of the RQ_TICKS reply (D layout, docs/protocol/history.md):
/// W secid, W board, G tradeno, L time, L price, B field, L volume, repeated
/// until secid 0xffff. The DLL accumulates tradeno/time/price relative to the
/// previous tick (I: the live format is not confirmed, S-negative).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tick {
    pub(crate) sec_id: u16,
    pub(crate) board: u16,
    pub(crate) trade_no: i64,
    /// Accumulated wire time (I).
    pub(crate) time: i64,
    /// Accumulated wire price units (I).
    pub(crate) price: i64,
    pub(crate) field: u8,
    pub(crate) volume: i64,
}

/// Decodes one RQ_TICKS reply payload.
pub(crate) fn parse_ticks_reply(payload: &[u8]) -> Result<Vec<Tick>> {
    let mut out = Vec::new();
    let (mut trade_no, mut time, mut price) = (0i64, 0i64, 0i64);
    let mut r = Reader::new(payload);
    loop {
        let sec_id = r.uint16().map_err(|e| malformed("RQ_TICKS secid", e))?;
        if sec_id == 0xffff {
            return Ok(out);
        }
        let board = r.uint16().map_err(|e| malformed("RQ_TICKS board", e))?;
        let delta_trade_no = r.int64().map_err(|e| malformed("RQ_TICKS tradeno", e))?;
        let delta_time = r.int32().map_err(|e| malformed("RQ_TICKS time", e))?;
        let delta_price = r.int32().map_err(|e| malformed("RQ_TICKS price", e))?;
        let field = r.byte().map_err(|e| malformed("RQ_TICKS field", e))?;
        let volume = r.int32().map_err(|e| malformed("RQ_TICKS volume", e))?;
        // Go integers wrap on overflow; a hostile delta must not panic.
        trade_no = trade_no.wrapping_add(delta_trade_no);
        time = time.wrapping_add(i64::from(delta_time));
        price = price.wrapping_add(i64::from(delta_price));
        out.push(Tick {
            sec_id,
            board,
            trade_no,
            time,
            price,
            field,
            volume: i64::from(volume),
        });
    }
}

impl Tick {
    /// Builds the typed tick event, resolving the identity and the price scale
    /// from the catalog. The time is stored as Unix seconds as-is (wire time
    /// units are I until the live capture confirms them).
    pub(crate) fn event(&self, cat: Option<&Catalog>) -> model::Tick {
        let mut ev = model::Tick {
            sec_id: self.sec_id,
            trade_no: self.trade_no,
            time: Timestamp::from_unix_secs_offset(self.time, 0),
            quantity: self.volume,
            period: self.field,
            ..Default::default()
        };
        if let Some(cat) = cat
            && let Some(sec) = cat.security(self.sec_id)
        {
            ev.symbol = Symbol::new("", sec.sec_code.clone());
            if let Some(board) = cat.board(self.board) {
                ev.symbol.board = board.code.clone();
            }
            if let Some(decimals) = cat.decimals(self.sec_id, self.board) {
                ev.price = Decimal::new(self.price, decimals);
            }
        }
        ev
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Symbol, Timestamp};
    use crate::records::catalog::load_catalog;
    use crate::records::records;
    use crate::testutil::fixture;
    use crate::wire::Writer;

    // The D-format parser of the RQ_TICKS reply (the live format is
    // unconfirmed: S-negative, oracle blocked, so this synthetic body is marked
    // I in the plan): W secid, W board, G tradeno, L time, L price, B field, L
    // volume until secid 0xffff. The time/price deltas are accumulated as the
    // DLL does (I).
    #[test]
    fn ticks_reply_parsed() {
        let mut w = Writer::new();
        w.uint16(26); // SBER
        w.uint16(37); // TQBR
        w.int64(0); // tradeno
        w.int32(29896980); // time (synthetic; I)
        w.int32(291420); // price raw (scale 2 from the catalog)
        w.byte(1); // period/buysell pack byte (I)
        w.int32(10); // volume
        w.uint16(26);
        w.uint16(37);
        w.int64(1); // tradeno delta (accumulated, I)
        w.int32(1); // time delta
        w.int32(10); // price delta
        w.byte(1);
        w.int32(20);
        w.uint16(0xffff);
        let ticks = parse_ticks_reply(w.bytes()).unwrap();
        assert_eq!(ticks.len(), 2);
        let (first, second) = (&ticks[0], &ticks[1]);
        assert!(
            first.sec_id == 26 && first.board == 37,
            "first identity = {first:?}"
        );
        assert_eq!(first.trade_no, 0);
        assert_eq!(second.trade_no, 1, "accumulated, I");
        assert!(first.time == 29896980 && second.time == 29896981);
        assert!(
            first.price == 291420 && second.price == 291430,
            "accumulated, I"
        );
        assert!(first.volume == 10 && second.volume == 20);
        let catalog = load_catalog("main1-demo.hex.gz");
        let ev = ticks[0].event(Some(&catalog));
        assert_eq!(ev.symbol, Symbol::new("TQBR", "SBER"));
        assert!(
            ev.price.units == 291420 && ev.price.scale == 2,
            "event price = {:?}",
            ev.price
        );
        assert_eq!(
            ev.time,
            Timestamp::from_unix_nanos(29896980 * 1_000_000_000)
        );
    }

    // The production S 0x5a record.
    #[test]
    fn parse_tick_record_s() {
        let payload = fixture("records/testdata/ticks-live-inject.hex");
        let (recs, err) = records(&payload);
        assert!(
            err.is_none() && recs.len() == 1 && recs[0].tag == TAG_TICK,
            "{recs:?} {err:?}"
        );
        let ticks = parse_tick_record(&recs[0].body).unwrap();
        assert_eq!(ticks.len(), 1);
        let tick = &ticks[0];
        assert!(
            tick.sec_id == 2412 && tick.board == 75 && tick.trade_no == 18027673956,
            "tick = {tick:?}"
        );
        assert!(
            tick.time == 1793865395 && tick.price == 29045 && tick.volume == 45,
            "tick = {tick:?}"
        );
        assert!(
            tick.period == b'N' && tick.buy_sell == b'B',
            "tick = {tick:?}"
        );
    }

    #[test]
    fn parse_tick_record_rejects_trailing_and_truncated() {
        let payload = fixture("records/testdata/ticks-live-inject.hex");
        let (recs, _) = records(&payload);
        let mut body = recs[0].body.clone();
        for n in 0..body.len() {
            assert!(parse_tick_record(&body[..n]).is_err(), "prefix {n}");
        }
        body.push(0);
        assert!(parse_tick_record(&body).is_err(), "trailing byte accepted");
        assert!(parse_ticks_reply(&[0x00, 0x1a]).is_err());
    }
}
