//! Port of `events_news.go`: R_NEWS 0x35 and R_NEWS_UPLOAD 0x36 (news.md, D/O). The 0x35
//! headers are reported as `<news_header>`; 0x36 flags=1 headers and flags=2 bodies are
//! S-confirmed. A body is emitted only for the requested header (pending get_news_body) and a
//! known id.

use super::super::{NANOS, State};
use crate::Result;
use crate::model::{Event, NewsBody, NewsHeader, Timestamp};
use crate::records::{self, cp1251};

fn header_of(h: &crate::records::NewsHeaderRecord) -> NewsHeader {
    NewsHeader {
        id: h.id,
        time: Timestamp::from_unix_nanos(h.timestamp.saturating_mul(NANOS)),
        source: h.source.clone(),
        title: h.title.clone(),
        flag: h.flag,
    }
}

impl State {
    fn store_news_header(&mut self, header: &NewsHeader) {
        if !self.events.news.contains_key(&header.id) {
            self.events.news_order.push(header.id);
        }
        self.events.news.insert(header.id, header.clone());
    }

    /// R_NEWS.
    pub(super) fn decode_news_header(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let parsed = records::parse_news_header(body).map_err(super::super::rec_err)?;
        let header = header_of(&parsed);
        self.store_news_header(&header);
        Ok(vec![Event::NewsHeader(header)])
    }

    /// R_NEWS_UPLOAD.
    pub(super) fn decode_news_upload(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let parsed = records::parse_news_upload(body).map_err(super::super::rec_err)?;
        let mut events = Vec::new();
        if let Some(h) = &parsed.header {
            let header = header_of(h);
            self.store_news_header(&header);
            events.push(Event::NewsHeader(header));
        }
        if parsed.package.is_empty() {
            return Ok(events);
        }
        let Ok(text) = records::unpack_news_body(&parsed.package) else {
            // The DLL logs "Failed to unpack body!" and drops the element; a bad package must
            // not abort the poll/run stream.
            return Ok(events);
        };
        let id = parsed.header.as_ref().map_or(parsed.news_id, |h| h.id);
        let text = cp1251(&text);
        // The body is stored only when its header is known (P3: silent store).
        if self.events.news.contains_key(&id) {
            self.events.news_bodies.insert(id, text.clone());
        }
        // P2: emit only for the S channel flags=2 AND when a get_news_body request is pending
        // and its header is known; flags=3/unknown header are silently stored (news.md).
        let requested = self.events.news_body_request;
        if parsed.flags & 2 != 0 && requested != 0 && self.events.news.contains_key(&requested) {
            self.events.news_body_request = 0;
            events.push(Event::NewsBody(NewsBody { id, text }));
        }
        Ok(events)
    }
}
