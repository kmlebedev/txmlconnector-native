//! Port of `native/client_news.go`: `get_old_news` and `get_news_body`. The headers and bodies
//! arrive asynchronously as RQ_MAIN 0x35/0x36 records and are decoded by `events/news.rs`.

use super::Client;
use crate::model::NewsBody;
use crate::session::RQ_GET_NEWS;
use crate::wire::Writer;
use crate::{Error, Result};

/// The RQ_GETNEWS payload: L from, L to, B count, B mode (D+O).
fn news_payload(from: i64, to: i64, count: u8, mode: u8) -> Vec<u8> {
    let mut w = Writer::new();
    w.int32(from as i32);
    w.int32(to as i32);
    w.byte(count);
    w.byte(mode);
    w.into_bytes()
}

impl Client {
    /// The RQ_GETNEWS from/to rule of news.md: the anchor is the MINIMUM stored header id (D:
    /// std::map first node; O: {1001,1500} -> 999/1001). An empty store sends 0..0x7fffffff.
    fn news_range(&self, count: i64) -> (i64, i64) {
        let s = self.lock();
        let Some(to) = s.events.news.keys().copied().min() else {
            return (0, 0x7fff_ffff);
        };
        ((to - count).max(0), to)
    }

    /// Sends get_old_news (RQ_GETNEWS 73, mode 1); the headers arrive asynchronously as
    /// 0x35/0x36 RQ_MAIN records and are reported as
    /// [`Event::NewsHeader`](crate::model::Event::NewsHeader) by `run`/`poll` (news.md, D/O).
    /// `count` must be in 1..=100.
    pub async fn old_news(&self, count: i32) -> Result<()> {
        if !(1..=100).contains(&count) {
            return Err(Error::InvalidArgument(format!(
                "News count must be in interval from 1 to 100. Received value is {count}"
            )));
        }
        let (from, to) = self.news_range(i64::from(count));
        self.inner
            .conn
            .request(RQ_GET_NEWS, news_payload(from, to, count as u8, 1))
            .await
            .map_err(|e| e.context("RQ_GETNEWS"))?;
        Ok(())
    }

    /// Sends get_news_body (RQ_GETNEWS 73, mode 2). S: the reply is always empty; the body
    /// arrives asynchronously as RQ_MAIN 0x36 flags=2 and is reported as
    /// [`Event::NewsBody`](crate::model::Event::NewsBody). The method returns after the request
    /// is sent, with only the requested id filled in. The header of `id` must be known.
    pub async fn news_body(&self, id: i64) -> Result<NewsBody> {
        if !self.lock().events.news.contains_key(&id) {
            return Err(Error::InvalidArgument(format!(
                "Header with id = {id} not found"
            )));
        }
        self.inner
            .conn
            .request(RQ_GET_NEWS, news_payload(id, id, 1, 2))
            .await
            .map_err(|e| e.context("RQ_GETNEWS"))?;
        self.lock().events.news_body_request = id;
        Ok(NewsBody {
            id,
            ..Default::default()
        })
    }
}
