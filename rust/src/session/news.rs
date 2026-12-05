//! Port of `native/session/news.go`.

/// RQ_GETNEWS (73), used by get_old_news (mode 1) and get_news_body (mode 2); the request
/// payloads are O-pinned in `native/client_news.go`.
pub(crate) const RQ_GET_NEWS: u8 = 73;

#[cfg(test)]
mod tests {
    #[test]
    fn get_news_request_type() {
        assert_eq!(super::RQ_GET_NEWS, 73);
    }
}
