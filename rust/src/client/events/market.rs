//! Ports of `events_alltrade.go`, `events_candles.go`, `events_clienttrade.go`,
//! `events_margin.go`, `events_message.go`, `events_quotation.go`, `events_quotes.go`,
//! `events_secparam.go` and `events_stoporder.go`.

use super::super::{NANOS, State};
use crate::Result;
use crate::model::{Event, MarketOrd, Message, SecRate, Symbol, Timestamp};
use crate::records;

/// The `<secid>` placeholder code the DLL uses when the secid is not in the catalog
/// (margin.md, D literal).
const UNKNOWN_MARKET_ORD_SEC_CODE: &str = "????????????";

impl State {
    fn rec_result<T>(r: std::result::Result<T, records::RecordsError>) -> Result<T> {
        r.map_err(super::super::rec_err)
    }

    /// The stable symbol of a decoded trade through the current catalog (Go `symbolOf`).
    fn symbol_of(&self, sec_id: u16, board: u16) -> Option<Symbol> {
        let cat = self.catalog.as_ref()?;
        let sec = cat.security(sec_id)?;
        let board = cat.board(board)?;
        Some(Symbol::new(board.code.clone(), sec.sec_code.clone()))
    }

    /// R_ALLTRADE: drops the replays the DLL would drop and converts the record to the typed
    /// trade.
    pub(super) fn decode_all_trade(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let raw = Self::rec_result(records::parse_all_trade(body))?;
        let fresh = match self.symbol_of(raw.sec_id, raw.board) {
            Some(sym) => self.events.dedup.fresh_symbol(&raw, &sym),
            None => self.events.dedup.fresh(&raw),
        };
        if !fresh {
            self.stats.duplicates += 1;
            return Ok(Vec::new());
        }
        let Some(cat) = self.catalog.as_ref() else {
            return Ok(Vec::new());
        };
        let trade = cat.trade(&raw, self.bias);
        self.stats.trades += 1;
        Ok(vec![Event::Trade(trade)])
    }

    /// R_HISTORY candles: the parts are collected by the history request of a later task;
    /// `run` must not emit them (the DLL only delivers the combined `<candles>` callback), so
    /// the record is validated and dropped.
    pub(super) fn decode_candles(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        Self::rec_result(records::parse_candles(body))?;
        Ok(Vec::new())
    }

    /// R_TRD: rendered only when the numeric client id matches the session's account (O:
    /// foreign trades are dropped).
    pub(super) fn decode_client_trade(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let raw = Self::rec_result(records::parse_client_trade(body))?;
        let Some((client, union)) = self.accounts.client_by_id(raw.client_id) else {
            return Ok(Vec::new());
        };
        // Go: an account with an empty code drops the trade.
        if client.is_empty() {
            return Ok(Vec::new());
        }
        let (client, union) = (client.to_owned(), union.to_owned());
        let mut ev = raw.event(self.catalog.as_ref());
        ev.client = client;
        ev.union = union;
        Ok(vec![Event::ClientTrade(ev)])
    }

    /// R_SEC_MKT_PERMIT, rendered as `<marketord>` (margin.md, O).
    pub(super) fn decode_sec_mkt_permit(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let parsed = Self::rec_result(records::parse_sec_mkt_permit(body))?;
        let sec_code = self
            .catalog
            .as_ref()
            .and_then(|c| c.security(parsed.sec_id))
            .map_or_else(
                || UNKNOWN_MARKET_ORD_SEC_CODE.to_owned(),
                |s| s.sec_code.clone(),
            );
        Ok(vec![Event::MarketOrd(MarketOrd {
            sec_id: parsed.sec_id,
            permit: parsed.permit,
            sec_code,
            ..Default::default()
        })])
    }

    /// R_SEC_RATE: stores the price per secid for the max-buy/sell formula and reports it.
    pub(super) fn decode_sec_rate(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let parsed = Self::rec_result(records::parse_sec_rate(body))?;
        self.events.margin_rates.insert(parsed.sec_id, parsed.value);
        Ok(vec![Event::SecRate(SecRate {
            sec_id: parsed.sec_id,
            value: parsed.value,
            ..Default::default()
        })])
    }

    /// R_MSG. The events are batched into one `Messages` by the poll (messages.md, O); the RQ_TIME
    /// bias converts the server wall seconds to UTC (UTC = wall + bias, messages.md D).
    pub(super) fn decode_message(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let parsed = Self::rec_result(records::parse_rmsg(body))?;
        let wall = Timestamp::from_unix_nanos(parsed.date.saturating_mul(NANOS));
        let instant = Timestamp::from_unix_nanos(wall.unix_nanos().saturating_add(self.bias));
        Ok(vec![Event::Message(Message {
            time: instant,
            wall_time: wall,
            urgent: parsed.flags & 1 != 0 || parsed.flags & 8 != 0,
            from: parsed.from,
            text: parsed.text,
            flags: parsed.flags,
        })])
    }

    /// R_QUOTATION.
    pub(super) fn decode_quotation(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let q = Self::rec_result(records::parse_quotation(body))?;
        Ok(vec![Event::Quotation(q.event(self.catalog.as_ref()))])
    }

    /// R_QUOTES.
    pub(super) fn decode_quotes(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let q = Self::rec_result(records::parse_quotes(body))?;
        Ok(vec![Event::Quotes(q.event(self.catalog.as_ref()))])
    }

    /// R_SEC_PARAM, rendered as `<sec_info_upd>`. The S-rule from the E07 capture: only a record
    /// with mask bit 0x8 set makes an event; the rest are muted updates.
    pub(super) fn decode_sec_param(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let p = Self::rec_result(records::parse_sec_param(body))?;
        if p.mask & 0x8 == 0 {
            return Ok(Vec::new());
        }
        // The DLL always knows the security from the snapshot; skipping an unknown secid is
        // safer than aborting the poll.
        let Some(sec) = self.catalog.as_ref().and_then(|c| c.security(p.sec_id)) else {
            return Ok(Vec::new());
        };
        Ok(vec![Event::SecInfoUpdate(p.sec_info_update(sec))])
    }

    /// R_STOP: conditional/stop order updates are rendered in the `<orders>` envelope (O).
    pub(super) fn decode_stop_order(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        // A valid but not-recovered update (status block/high mask bits) must not abort the
        // poll: drop it (I) and keep the session alive.
        let Ok(raw) = records::parse_stop_order(body) else {
            return Ok(Vec::new());
        };
        let mut client = String::new();
        if raw.has_client {
            if raw.client_id < 0 {
                return Ok(Vec::new());
            }
            match self.accounts.client_by_id(raw.client_id) {
                Some((code, _)) => client = code.to_owned(),
                // A foreign/unknown client: the DLL ignores the update.
                None => return Ok(Vec::new()),
            }
        }
        if raw.has_sec && raw.sec_id == 0xffff {
            return Ok(Vec::new());
        }
        let mut ev = raw.event(self.catalog.as_ref());
        ev.client = client;
        ev.author = self.login.clone();
        Ok(vec![Event::StopOrder(ev)])
    }
}
