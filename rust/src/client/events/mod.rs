//! Port of `native/events*.go`: the conversion of the RQ_MAIN records into [`Event`]s.
//!
//! Go registers one decoder per record tag from `init()`; here one `match` on the tag in
//! [`State::decode`] does the same, and the per-family state (orders, news, options, ticks, the
//! trade dedup) lives in [`EventState`]. Decoders run under the client state lock: they never
//! await and never call `Client` methods.

mod market;
mod news;
mod options;
mod order;
mod ticks;

use std::collections::HashMap;

use super::State;
use crate::Result;
use crate::model::{Event, Messages, OptionFamily, OptionStrikes, Order};
use crate::records::{
    self, OrderNew, TAG_ALL_TRADE, TAG_CANDLES, TAG_CLIENT_ASSET, TAG_CLIENT_NEW, TAG_CLIENT_TRADE,
    TAG_END_OF_FAMILIES, TAG_END_OF_FAMILY, TAG_FAMILY, TAG_MESSAGE, TAG_NEWS, TAG_NEWS_UPLOAD,
    TAG_ORDER_MODIFY, TAG_ORDER_NEW, TAG_OVERNIGHT, TAG_QUOTATION, TAG_QUOTES, TAG_SEC_MKT_PERMIT,
    TAG_SEC_PARAM, TAG_SEC_RATE, TAG_STOP_ORDER, TAG_STRIKES, TAG_TICK, TAG_UNION, TradeDedup,
};

/// The state the event decoders keep between records (the Go `Client` fields they touch).
#[derive(Default)]
pub(crate) struct EventState {
    pub(crate) dedup: TradeDedup,
    /// Orders by transaction id, with their arrival order, for the R_ORD_MODIFY updates.
    orders: HashMap<u64, Order>,
    order_order: Vec<u64>,
    /// Orders that arrived before their R_CLN_NEW record.
    pending_orders: Vec<OrderNew>,
    /// R_SEC_RATE price per secid, for the max-buy/sell formula of the margin methods.
    pub(crate) margin_rates: HashMap<u16, i64>,
    /// Accumulated 0x5a tick deltas per (secid, board).
    tick_trade_nos: HashMap<(u16, u16), i64>,
    tick_times: HashMap<(u16, u16), i64>,
    /// The get_news_body id waiting for its 0x36 flags=2 body.
    pub(crate) news_body_request: i64,
    /// The news header store with its arrival order.
    pub(crate) news: HashMap<i64, crate::model::NewsHeader>,
    /// The header ids in arrival order. Like Go's `newsOrder` it is only written: nothing reads
    /// it yet.
    #[allow(dead_code)]
    news_order: Vec<i64>,
    /// The unpacked text of the bodies whose header is known. Like Go's `newsBodies` it is only
    /// written: the body is delivered as an event, nothing reads the store yet.
    #[allow(dead_code)]
    news_bodies: HashMap<i64, String>,
    /// R_FAMILY records by underlying and family id.
    option_families: HashMap<u16, HashMap<i32, OptionFamily>>,
    /// R_STRIKES lists collected until their final byte.
    option_strikes: HashMap<(u16, i64), OptionStrikes>,
}

impl EventState {
    /// The option families of an underlying by date (Go `sortedFamiliesLocked`).
    pub(crate) fn sorted_families(&self, sec_id: u16) -> Vec<OptionFamily> {
        let mut families: Vec<OptionFamily> = self
            .option_families
            .get(&sec_id)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        families.sort_by_key(|f| f.family_id);
        families
    }

    /// Clears the decoder state a new session replaces (the event part of Go
    /// `resetAccountsLocked` plus the order store reset of `relogin`): the orders, the R_SEC_RATE
    /// prices, the tick deltas and the pending news body request. The trade dedup survives, so
    /// trades replayed by the new session are dropped; the news and option stores are kept, as
    /// in Go.
    pub(crate) fn reset_session(&mut self) {
        self.orders.clear();
        self.order_order.clear();
        self.pending_orders.clear();
        self.margin_rates.clear();
        self.tick_trade_nos.clear();
        self.tick_times.clear();
        self.news_body_request = 0;
    }

    /// Fills every store `reset_session` clears, plus the news store it keeps (tests).
    #[cfg(test)]
    pub(crate) fn seed_session_for_test(&mut self) {
        self.orders.insert(1, Order::default());
        self.order_order.push(1);
        self.pending_orders.push(OrderNew::default());
        self.margin_rates.insert(26, 30512);
        self.tick_trade_nos.insert((26, 37), 9_000_000_001);
        self.tick_times.insert((26, 37), 1);
        self.news_body_request = 7;
        self.news.insert(1, crate::model::NewsHeader::default());
    }

    /// Whether the stores `reset_session` clears are empty; `None` when the news store (which
    /// must survive) is empty too (tests).
    #[cfg(test)]
    pub(crate) fn session_is_clear(&self) -> Option<bool> {
        if self.news.is_empty() {
            return None;
        }
        Some(
            self.orders.is_empty()
                && self.order_order.is_empty()
                && self.pending_orders.is_empty()
                && self.margin_rates.is_empty()
                && self.tick_trade_nos.is_empty()
                && self.tick_times.is_empty()
                && self.news_body_request == 0,
        )
    }
}

impl State {
    /// Decodes one record into events (the Go `decoders[tag]` table). A tag without a decoder
    /// yields no event; its catalog mutations were applied by the caller.
    pub(super) fn decode(&mut self, rec: &records::Record) -> Result<Vec<Event>> {
        let body = rec.body.as_slice();
        match rec.tag {
            TAG_CLIENT_NEW => {
                let mut events = self.accounts.decode_client_new(body)?;
                // The orders that waited for this client are resolved now (Go
                // `flushPendingOrdersLocked`), after the account event.
                let id = records::parse_client_new(body).map_err(super::rec_err)?.id;
                events.extend(self.flush_pending_orders(id));
                Ok(events)
            }
            TAG_CLIENT_ASSET => self
                .accounts
                .decode_client_asset(body, self.catalog.as_ref()),
            TAG_OVERNIGHT => self.accounts.decode_overnight(body),
            TAG_UNION => self.accounts.decode_union(body),
            TAG_ALL_TRADE => self.decode_all_trade(body),
            TAG_CANDLES => self.decode_candles(body),
            TAG_CLIENT_TRADE => self.decode_client_trade(body),
            TAG_SEC_MKT_PERMIT => self.decode_sec_mkt_permit(body),
            TAG_SEC_RATE => self.decode_sec_rate(body),
            TAG_MESSAGE => self.decode_message(body),
            TAG_NEWS => self.decode_news_header(body),
            TAG_NEWS_UPLOAD => self.decode_news_upload(body),
            TAG_FAMILY => self.decode_option_family(body),
            TAG_END_OF_FAMILIES => self.decode_end_of_families(body),
            TAG_END_OF_FAMILY => self.decode_end_of_family(body),
            TAG_STRIKES => self.decode_option_strikes(body),
            TAG_ORDER_NEW => self.decode_order_new(body),
            TAG_ORDER_MODIFY => self.decode_order_modify(body),
            TAG_QUOTATION => self.decode_quotation(body),
            TAG_QUOTES => self.decode_quotes(body),
            TAG_SEC_PARAM => self.decode_sec_param(body),
            TAG_STOP_ORDER => self.decode_stop_order(body),
            TAG_TICK => self.decode_tick(body),
            _ => Ok(Vec::new()),
        }
    }
}

/// The DLL batches all R_MSG records of one RQ_MAIN reply into one `<messages>` callback
/// (messages.md, O); the batch takes the position of the first message in the wire order.
pub(super) fn batch_messages(events: Vec<Event>) -> Vec<Event> {
    if !events.iter().any(|e| matches!(e, Event::Message(_))) {
        return events;
    }
    let mut items = Vec::new();
    let mut kept = Vec::with_capacity(events.len());
    let mut batch_at = None;
    for ev in events {
        match ev {
            Event::Message(m) => {
                batch_at.get_or_insert(kept.len());
                items.push(m);
            }
            other => kept.push(other),
        }
    }
    let at = batch_at.unwrap_or(0);
    kept.insert(at, Event::Messages(Messages { items }));
    kept
}

#[cfg(test)]
mod tests;
