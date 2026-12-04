//! Port of `native/client_ticks.go`: the tick stream of RQ_SUBSCRIBE_TICKS and the RQ_TICKS
//! poll. The ticks of the stream are decoded by `events/ticks.rs`.

use super::{Client, rec_err};
use crate::model::{Symbol, Tick};
use crate::records;
use crate::session::{TickItem, ticks_payload};
use crate::{Error, Result};

/// Subscribes the tick stream of one security from a trade number (Go `TickRequest`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TickRequest {
    /// The security (board code and seccode).
    pub symbol: Symbol,
    /// The trade number to start from; 0 for the beginning of the day.
    pub trade_no: i64,
}

impl TickRequest {
    /// A request of `symbol` from `trade_no`.
    pub fn new(symbol: Symbol, trade_no: i64) -> Self {
        Self { symbol, trade_no }
    }
}

impl Client {
    /// Sends RQ_SUBSCRIBE_TICKS for the given securities (D/S: B filter, then {W secid, W board,
    /// G tradeno}*, written in the reverse of the given order, as the DLL writes the XML list).
    /// The server answers with an empty reply; the ticks arrive as RQ_MAIN records 0x5a and are
    /// reported as [`Event::Ticks`](crate::model::Event::Ticks) by `run`/`poll` (S,
    /// history.md). RQ_TICKS polling is refuted on production and [`Client::poll_ticks`] is
    /// kept only for the D/I compatibility tests.
    pub async fn subscribe_ticks(&self, filter: bool, reqs: &[TickRequest]) -> Result<()> {
        let items = self.tick_items(reqs)?;
        self.inner
            .conn
            .subscribe_ticks(ticks_payload(filter, &items))
            .await
    }

    /// Polls RQ_TICKS (direct reply frame, not RQ_MAIN) and returns the decoded ticks. The live
    /// format is unconfirmed (S-negative), so the parser interpretation is marked I in
    /// `records`.
    pub async fn poll_ticks(&self, filter: bool, reqs: &[TickRequest]) -> Result<Vec<Tick>> {
        let items = self.tick_items(reqs)?;
        let payload = self
            .inner
            .conn
            .poll_ticks(ticks_payload(filter, &items))
            .await?;
        let raw = records::parse_ticks_reply(&payload).map_err(rec_err)?;
        let s = self.lock();
        Ok(raw.iter().map(|t| t.event(s.catalog.as_ref())).collect())
    }

    /// Resolves the requests through the catalog, in the reverse order the DLL writes them (S/D).
    fn tick_items(&self, reqs: &[TickRequest]) -> Result<Vec<TickItem>> {
        let s = self.lock();
        let Some(catalog) = s.catalog.as_ref() else {
            return Err(Error::NotConnected);
        };
        let mut items = Vec::with_capacity(reqs.len());
        for req in reqs.iter().rev() {
            let Some((sec, board)) = catalog.lookup(&req.symbol.board, &req.symbol.sec_code) else {
                return Err(Error::InvalidArgument(format!(
                    "transaq: unknown security {}",
                    req.symbol
                )));
            };
            items.push(TickItem {
                sec_id: sec.sec_id,
                board: board.num,
                trade_no: req.trade_no,
            });
        }
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Writer;

    fn write_tick(w: &mut Writer) {
        w.uint16(26);
        w.uint16(37);
        w.int64(1);
        w.int32(1);
        w.int32(1);
        w.int32(1);
        w.byte(b'N');
        w.byte(b'B');
        w.int32(0);
        w.int32(0);
    }

    /// A missing 0xffff terminator and trailing bytes are explicit errors, not a silently
    /// swallowed stream.
    #[test]
    fn tick_parse_negatives() {
        let mut no_term = Writer::new();
        write_tick(&mut no_term);
        assert!(records::parse_tick_record(no_term.bytes()).is_err());

        let mut trailing = Writer::new();
        write_tick(&mut trailing);
        trailing.uint16(0xffff);
        trailing.byte(0xaa);
        assert!(records::parse_tick_record(trailing.bytes()).is_err());

        assert!(records::parse_tick_record(&[0x00]).is_err());

        // The well-formed record parses.
        let mut ok = Writer::new();
        write_tick(&mut ok);
        ok.uint16(0xffff);
        assert_eq!(records::parse_tick_record(ok.bytes()).unwrap().len(), 1);
    }
}
