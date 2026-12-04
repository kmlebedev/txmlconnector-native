//! Port of the splitter part of `native/records/ticks.go`: RQ_MAIN 0x5a TICK
//! (S: ticks arrive as RQ_MAIN records, not RQ_TICKS). The typed decoders
//! belong to a later task.

use super::{Result, malformed};
use crate::wire::Reader;

/// RQ_MAIN 0x5a TICK.
pub(crate) const TAG_TICK: u8 = 0x5a;

/// Consumes one 0x5a body from the splitter reader: W secid, W board, G
/// tradeno, L time, L price, L quantity, B period, B buysell, L X, L Y,
/// repeated until W secid == 0xffff (S + D, history.md).
pub(crate) fn skip_tick_record(r: &mut Reader<'_>) -> Result<()> {
    loop {
        let sec_id = r.uint16().map_err(|e| malformed("TICK secid", e))?;
        if sec_id == 0xffff {
            return Ok(());
        }
        r.uint16().map_err(|e| malformed("TICK board", e))?;
        r.int64().map_err(|e| malformed("TICK tradeno", e))?;
        r.int32().map_err(|e| malformed("TICK time", e))?;
        r.int32().map_err(|e| malformed("TICK price", e))?;
        r.int32().map_err(|e| malformed("TICK quantity", e))?;
        r.byte().map_err(|e| malformed("TICK period", e))?;
        r.byte().map_err(|e| malformed("TICK buysell", e))?;
        r.int32().map_err(|e| malformed("TICK X", e))?;
        r.int32().map_err(|e| malformed("TICK Y", e))?;
    }
}
