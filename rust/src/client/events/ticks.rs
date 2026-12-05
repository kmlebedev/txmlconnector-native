//! Port of `events_ticks.go`: RQ_MAIN 0x5a records (S: no RQ_TICKS polling on production).

use std::time::{SystemTime, UNIX_EPOCH};

use super::super::{NANOS, State};
use crate::Result;
use crate::model::{Decimal, Event, Symbol, Tick, Ticks, Timestamp};
use crate::records;

impl State {
    /// R_TICK: one `Ticks` batch per record. tradeno and time are cumulative deltas, added to
    /// the per-security state (D/S).
    pub(super) fn decode_tick(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let raw = records::parse_tick_record(body).map_err(super::super::rec_err)?;
        let mut items = Vec::with_capacity(raw.len());
        for tick in &raw {
            let key = (tick.sec_id, tick.board);
            let trade_no = {
                let v = self.events.tick_trade_nos.entry(key).or_insert(0);
                *v = v.wrapping_add(tick.trade_no);
                *v
            };
            let tm = {
                let v = self.events.tick_times.entry(key).or_insert(0);
                *v = v.wrapping_add(tick.time);
                *v
            };
            // A zero accumulated time falls back to the start of the (UTC) day.
            let time = if tm == 0 {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64);
                Timestamp::from_unix_nanos(now.div_euclid(86_400) * 86_400 * NANOS)
            } else {
                Timestamp::from_unix_nanos(tm.saturating_mul(NANOS))
            };
            let mut ev = Tick {
                sec_id: tick.sec_id,
                trade_no,
                time,
                quantity: tick.volume,
                period: tick.period,
                buy_sell: tick.buy_sell,
                ..Default::default()
            };
            if let Some(cat) = self.catalog.as_ref() {
                let mut symbol = Symbol::default();
                if let Some(sec) = cat.security(tick.sec_id) {
                    symbol.sec_code = sec.sec_code.clone();
                }
                if let Some(board) = cat.board(tick.board) {
                    symbol.board = board.code.clone();
                    ev.board = board.code.clone();
                }
                ev.symbol = symbol;
                if let Some(decimals) = cat.decimals(tick.sec_id, tick.board) {
                    ev.price = Decimal::new(tick.price, decimals);
                }
            }
            items.push(ev);
        }
        Ok(vec![Event::Ticks(Ticks { items })])
    }
}
