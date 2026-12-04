//! Port of `native/model/news.go`.

use super::Timestamp;

/// NewsHeader is one `<news_header>` callback (R_NEWS 0x35 / R_NEWS_UPLOAD 0x36, PDF 4.19; news.md D/O). Time is the wire Unix timestamp; the XML render uses the local machine time like the DLL.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NewsHeader {
    /// Identifier.
    pub id: i64,
    /// Time of the event.
    pub time: Timestamp,
    /// Source.
    pub source: String,
    /// Title.
    pub title: String,
    /// 0 in the O runs; meaning I.
    pub flag: u8,
}

/// NewsBody is one `<news_body>` callback (PDF 4.20). S: reply 73 is empty and the body arrives as RQ_MAIN 0x36 flags=2; Text is UTF-8 (CP1251 decoded).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NewsBody {
    /// Identifier.
    pub id: i64,
    /// Text.
    pub text: String,
}
