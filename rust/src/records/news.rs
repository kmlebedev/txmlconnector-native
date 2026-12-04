//! Port of `native/records/news.go`. R_NEWS (0x35) and R_NEWS_UPLOAD (0x36)
//! are unsized records with variable C-strings (no zero padding): the
//! splitter walks the fields to find the end (news.md, D/O).
//!
//! The zlib body package (R_NEWS_UPLOAD flags=2, [`unpack_news_body`]) needs an
//! inflate implementation, which is pending the dependency decision: until
//! then the S flags=2 form is reported as an unknown-layout record, exactly as
//! the splitter did before this task, and [`unpack_news_body`] returns an
//! error after validating the package header.

use super::{RecordsError, Result, malformed, read_c_text};
use crate::wire::Reader;

/// R_NEWS.
pub(crate) const TAG_NEWS: u8 = 0x35;
/// R_NEWS_UPLOAD.
pub(crate) const TAG_NEWS_UPLOAD: u8 = 0x36;

/// One 0x35/0x36 header body (news.md, D/O).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct NewsHeaderRecord {
    pub(crate) id: i64,
    /// Unix seconds; the DLL prints it as local machine time.
    pub(crate) timestamp: i64,
    pub(crate) source: String,
    pub(crate) title: String,
    /// 0 in the O runs; meaning I.
    pub(crate) flag: u8,
}

/// The 0x36 record: an optional header and/or a packed body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct NewsUpload {
    pub(crate) flags: u8,
    pub(crate) header: Option<NewsHeaderRecord>,
    /// Id of the body (flags==2 form).
    pub(crate) news_id: i64,
    pub(crate) has_id: bool,
    /// int32 uncompressed size + zlib stream (flags&2).
    pub(crate) package: Vec<u8>,
}

fn read_news_header_fields(r: &mut Reader<'_>) -> Result<NewsHeaderRecord> {
    let id = r.int32().map_err(|e| malformed("R_NEWS id", e))?;
    let ts = r.int32().map_err(|e| malformed("R_NEWS timestamp", e))?;
    let source = read_c_text(r, 16, "R_NEWS source")?;
    let title = read_c_text(r, 128, "R_NEWS title")?;
    let flag = r.byte().map_err(|e| malformed("R_NEWS flag", e))?;
    Ok(NewsHeaderRecord {
        id: i64::from(id),
        timestamp: i64::from(ts),
        source,
        title,
        flag,
    })
}

fn unknown() -> RecordsError {
    RecordsError::Unknown {
        tag: TAG_NEWS_UPLOAD,
        offset: 0,
    }
}

/// Returns the length of an S flags=2 package (int32 uncompressed size + zlib
/// stream) after the fixed unknown 4-byte field. Go locates the zlib stream end
/// by decoding it; that needs an inflate implementation, which is pending the
/// dependency decision, so every package is reported as an unknown-layout
/// record, never guessed at ("consume the rest" would swallow the next record).
fn news_body_package_len(rest: &[u8]) -> Result<usize> {
    let _ = rest;
    Err(unknown())
}

/// Consumes one 0x35/0x36 record body from the splitter reader.
pub(crate) fn skip_news(tag: u8, r: &mut Reader<'_>) -> Result<()> {
    match tag {
        TAG_NEWS => read_news_header_fields(r).map(|_| ()),
        TAG_NEWS_UPLOAD => {
            let flags = r.byte().map_err(|e| malformed("R_NEWS_UPLOAD flags", e))?;
            if flags & 1 != 0 {
                read_news_header_fields(r)?;
            }
            if flags & 2 != 0 {
                if flags & 1 == 0 {
                    r.int32()
                        .map_err(|e| malformed("R_NEWS_UPLOAD news id", e))?;
                }
                if flags & 1 != 0 {
                    // Header+body (flags=3): legacy explicit package length; it
                    // has no S capture and stays on the previous D/O layout.
                    let size = r
                        .int32()
                        .map_err(|e| malformed("R_NEWS_UPLOAD package length", e))?;
                    if size < 0 || size as usize > r.len() {
                        return Err(unknown());
                    }
                    return r
                        .skip(size as usize)
                        .map_err(|e| malformed("R_NEWS_UPLOAD package", e));
                }
                // S flags=2: L id, 4 unknown bytes, then int32+zlib package.
                // Find the zlib stream end instead of guessing the unknown
                // field as a length.
                r.skip(4).map_err(|_| unknown())?;
                let n = news_body_package_len(r.remaining())?;
                return r.skip(n).map_err(|e| malformed("R_NEWS_UPLOAD package", e));
            }
            Ok(())
        }
        _ => Err(RecordsError::Malformed(format!(
            "R_NEWS: unexpected tag {tag:#x}"
        ))),
    }
}

/// Decodes one 0x35 body.
pub(crate) fn parse_news_header(body: &[u8]) -> Result<NewsHeaderRecord> {
    let mut r = Reader::new(body);
    let h = read_news_header_fields(&mut r)?;
    if r.len() > 0 {
        return Err(RecordsError::Malformed(format!(
            "RNEWS: {} trailing bytes",
            r.len()
        )));
    }
    Ok(h)
}

/// Decodes one 0x36 body.
pub(crate) fn parse_news_upload(body: &[u8]) -> Result<NewsUpload> {
    let mut out = NewsUpload::default();
    let mut r = Reader::new(body);
    let flags = r.byte().map_err(|e| malformed("R_NEWS_UPLOAD flags", e))?;
    out.flags = flags;
    if flags & 1 != 0 {
        out.header = Some(read_news_header_fields(&mut r)?);
    }
    if flags & 2 != 0 {
        if flags & 1 == 0 {
            let id = r
                .int32()
                .map_err(|e| malformed("R_NEWS_UPLOAD news id", e))?;
            out.news_id = i64::from(id);
            out.has_id = true;
        }
        if flags & 1 != 0 {
            let size = r
                .int32()
                .map_err(|e| malformed("R_NEWS_UPLOAD package length", e))?;
            if size < 0 || size as usize > r.len() {
                return Err(unknown());
            }
            out.package = r
                .raw(size as usize)
                .map_err(|e| malformed("R_NEWS_UPLOAD package", e))?
                .to_vec();
        } else {
            // S flags=2: L id, unknown 4 bytes, then int32+zlib package; take
            // exactly the zlib stream, do not guess the unknown field as a
            // length.
            r.skip(4).map_err(|_| unknown())?;
            let n = news_body_package_len(r.remaining())?;
            out.package = r
                .raw(n)
                .map_err(|e| malformed("R_NEWS_UPLOAD package", e))?
                .to_vec();
        }
    }
    if r.len() > 0 {
        return Err(RecordsError::Malformed(format!(
            "R_NEWS_UPLOAD: {} trailing bytes",
            r.len()
        )));
    }
    Ok(out)
}

/// Decodes the packed body: int32 little-endian uncompressed size followed by
/// a zlib stream (D: FUN_180451c10). The byte order is the one the fixture
/// demonstrates; the DLL code path is I beyond that.
///
/// The header is validated like Go; the inflate step is not implemented yet
/// (pending the zlib dependency decision) and returns an error.
pub(crate) fn unpack_news_body(pkg: &[u8]) -> Result<Vec<u8>> {
    if pkg.len() < 8 {
        return Err(RecordsError::Malformed(format!(
            "news package: {} bytes, need at least 8",
            pkg.len()
        )));
    }
    let expected = u32::from_le_bytes([pkg[0], pkg[1], pkg[2], pkg[3]]);
    if expected as usize > 16 << 20 {
        return Err(RecordsError::Malformed(format!(
            "news package: suspicious uncompressed size {expected}"
        )));
    }
    Err(RecordsError::Malformed(
        "news package inflate: zlib is not available (pending dependency decision)".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::message::parse_rmsg;
    use crate::records::{RecordsError, records};
    use crate::testutil::fixture;
    use crate::wire::Writer;

    fn news_fixture() -> Vec<u8> {
        fixture("records/testdata/news-inject.hex")
    }

    // The unsized 0x35/0x36 records split by their variable C-strings (no
    // padding), not by a size prefix. The header part runs without zlib.
    #[test]
    fn news_records_split_headers() {
        let (recs, err) = records(&news_fixture());
        assert!(err.is_none(), "Records: {err:?}");
        assert!(
            recs.len() == 2 && recs[0].tag == TAG_NEWS && recs[1].tag == TAG_NEWS_UPLOAD,
            "records = {recs:?}"
        );
        let header = parse_news_header(&recs[0].body).unwrap();
        assert!(
            header.id == 1001
                && header.source == "TESTNEWSSOURCE"
                && header.title == "Test news title",
            "header = {header:?}"
        );
        let upload = parse_news_upload(&recs[1].body).unwrap();
        let h = upload.header.as_ref().expect("upload header");
        assert!(
            h.id == 2002 && h.title == "Upload news title",
            "upload = {upload:?}"
        );
        assert!(!upload.package.is_empty());
    }

    // Same as the Go test: the full flow including the zlib body.
    #[test]
    #[ignore = "needs zlib (pending dependency decision)"]
    fn news_records_split() {
        let (recs, err) = records(&news_fixture());
        assert!(err.is_none(), "Records: {err:?}");
        assert!(
            recs.len() == 2 && recs[0].tag == TAG_NEWS && recs[1].tag == TAG_NEWS_UPLOAD,
            "records = {recs:?}"
        );
        let header = parse_news_header(&recs[0].body).unwrap();
        assert!(
            header.id == 1001
                && header.source == "TESTNEWSSOURCE"
                && header.title == "Test news title",
            "header = {header:?}"
        );
        let upload = parse_news_upload(&recs[1].body).unwrap();
        let h = upload.header.as_ref().expect("upload header");
        assert!(
            h.id == 2002 && h.title == "Upload news title",
            "upload = {upload:?}"
        );
        let body = unpack_news_body(&upload.package).unwrap();
        assert_eq!(body, b"Test news body text");
    }

    // A C-string without NUL, a bad package and a wrong uncompressed length
    // are explicit errors.
    #[test]
    fn news_parse_negatives() {
        // 0x35 body truncated in the source C-string.
        let body = [0x91, 0x3e, 0x06, 0xa9, 0x90, 0x06, b'A', b'B'];
        assert!(
            parse_news_header(&body).is_err(),
            "truncated C-string accepted"
        );
        let mut w = Writer::new();
        w.byte(2); // flags: body only
        w.int32(7); // news id
        w.raw(&[0u8; 4]); // S: unknown 4-byte field
        w.raw(&[1, 2, 3, 4]); // not a zlib stream
        let err = parse_news_upload(w.bytes()).unwrap_err();
        assert!(
            matches!(err, RecordsError::Unknown { .. }),
            "bad S package err = {err:?}, want Unknown"
        );
    }

    // Exactly max characters are valid (NUL is the next byte), one more is an
    // explicit error (news.md/messages.md: length edge is I).
    #[test]
    fn c_string_boundaries() {
        let mk_news = |source: &str, title: &str| {
            let mut w = Writer::new();
            w.int32(1);
            w.int32(1762300000);
            w.raw(source.as_bytes());
            w.byte(0);
            w.raw(title.as_bytes());
            w.byte(0);
            w.byte(0);
            w.into_bytes()
        };
        let r = |n: usize, c: &str| c.repeat(n);
        assert!(
            parse_news_header(&mk_news(&r(16, "S"), &r(128, "T"))).is_ok(),
            "max-length header"
        );
        assert!(
            parse_news_header(&mk_news(&r(17, "S"), "T")).is_err(),
            "17-byte source accepted"
        );
        assert!(
            parse_news_header(&mk_news("S", &r(129, "T"))).is_err(),
            "129-byte title accepted"
        );
        let mut msg = Writer::new();
        msg.byte(0);
        msg.string(&r(20, "F"), 20);
        msg.int32(1762300000);
        msg.string(&r(1024, "X"), 1024);
        assert!(parse_rmsg(msg.bytes()).is_ok(), "max-length message");
        let mut too_long = Writer::new();
        too_long.byte(0);
        too_long.raw(r(21, "F").as_bytes());
        too_long.byte(0);
        too_long.int32(1762300000);
        too_long.string("X", 1024);
        assert!(
            parse_rmsg(too_long.bytes()).is_err(),
            "21-byte from accepted"
        );
    }

    // Unsized news records are followed by the next record without losing
    // alignment (0x18 overnight after 0x35+0x36).
    #[test]
    fn news_mixed_stream() {
        let mut stream = news_fixture();
        stream.extend([0x18, 0x01]);
        let (recs, err) = records(&stream);
        assert!(err.is_none(), "Records: {err:?}");
        assert!(recs.len() == 3 && recs[2].tag == 0x18, "records = {recs:?}");
    }

    // Two 0x35 records back to back split correctly.
    #[test]
    fn news_two_headers() {
        let (recs, err) = records(&news_fixture());
        assert!(err.is_none() && recs.len() == 2, "fixture: {err:?}");
        let mut one = vec![recs[0].tag];
        one.extend(&recs[0].body);
        let stream = [one.clone(), one].concat();
        let (got, err) = records(&stream);
        assert!(
            err.is_none() && got.len() == 2,
            "two headers: {err:?}, {got:?}"
        );
    }

    // The body-only form (flags=2) has its own news id.
    #[test]
    #[ignore = "needs zlib (pending dependency decision)"]
    fn news_upload_flags2() {
        let (recs, err) = records(&news_fixture());
        assert!(err.is_none() && recs.len() == 2, "fixture: {err:?}");
        let upload = parse_news_upload(&recs[1].body).unwrap();
        let header = upload.header.as_ref().unwrap();
        let mut w = Writer::new();
        w.byte(2);
        w.int32(header.id as i32);
        w.raw(&[0u8; 4]); // S: unknown 4-byte field, then package
        w.raw(&upload.package);
        let parsed = parse_news_upload(w.bytes()).unwrap();
        assert!(
            parsed.has_id
                && parsed.news_id == header.id
                && parsed.package.len() == upload.package.len(),
            "parsed = {parsed:?}"
        );
        assert_eq!(
            unpack_news_body(&parsed.package).unwrap(),
            b"Test news body text"
        );
    }

    // flags=1 (header only) and flags=2 (body only) are both unsized walkers
    // and keep the stream aligned when concatenated.
    #[test]
    #[ignore = "needs zlib (pending dependency decision)"]
    fn news_upload_flag_forms() {
        let (recs, err) = records(&news_fixture());
        assert!(err.is_none() && recs.len() == 2, "fixture: {err:?}");
        let upload = parse_news_upload(&recs[1].body).unwrap();
        assert!(upload.header.is_some());
        let mut header = Writer::new();
        header.byte(1);
        header.int32(1500);
        header.int32(1762300000);
        header.string("SRC", 16);
        header.string("Title", 128);
        header.byte(0);
        let mut body = Writer::new();
        body.byte(2);
        body.int32(2002);
        body.raw(&[0u8; 4]); // S: unknown 4-byte field, then int32+zlib package
        body.raw(&upload.package);
        let mut stream = vec![TAG_NEWS_UPLOAD];
        stream.extend(header.bytes());
        stream.push(TAG_NEWS_UPLOAD);
        stream.extend(body.bytes());
        let (got, err) = records(&stream);
        assert!(
            err.is_none() && got.len() == 2,
            "flags forms: {err:?}, {got:?}"
        );
        let p = parse_news_upload(&got[0].body).unwrap();
        assert!(
            p.header.as_ref().is_some_and(|h| h.id == 1500),
            "flags=1: {p:?}"
        );
        let p = parse_news_upload(&got[1].body).unwrap();
        assert!(p.has_id && p.news_id == 2002, "flags=2: {p:?}");
    }

    // flags=1 (header only) keeps working without zlib.
    #[test]
    fn news_upload_header_only_form() {
        let mut header = Writer::new();
        header.byte(1);
        header.int32(1500);
        header.int32(1762300000);
        header.string("SRC", 16);
        header.string("Title", 128);
        header.byte(0);
        let mut stream = vec![TAG_NEWS_UPLOAD];
        stream.extend(header.bytes());
        let (got, err) = records(&stream);
        assert!(err.is_none() && got.len() == 1, "{err:?}, {got:?}");
        let p = parse_news_upload(&got[0].body).unwrap();
        let h = p.header.unwrap();
        assert!(p.flags == 1 && h.id == 1500 && h.source == "SRC" && h.title == "Title");
        assert!(p.package.is_empty() && !p.has_id);
        // A package length beyond the body is the unknown-layout error.
        let mut bad = Writer::new();
        bad.byte(3);
        bad.int32(1);
        bad.int32(2);
        bad.string("S", 16);
        bad.string("T", 128);
        bad.byte(0);
        bad.int32(500);
        assert!(matches!(
            parse_news_upload(bad.bytes()),
            Err(RecordsError::Unknown { .. })
        ));
    }

    // The zlib dependency is not decided yet: flags=2 keeps being reported as
    // an unknown-layout record by the splitter instead of being guessed at.
    #[test]
    fn news_upload_flags2_is_unknown_until_zlib() {
        let mut stream = vec![TAG_NEWS_UPLOAD];
        let mut w = Writer::new();
        w.byte(2);
        w.int32(7);
        w.raw(&[0u8; 4]);
        w.raw(&[0x78, 0x9c, 0, 0, 0, 0, 0, 0]);
        stream.extend(w.bytes());
        let (_, err) = records(&stream);
        assert!(
            matches!(
                err,
                Some(RecordsError::Unknown {
                    tag: TAG_NEWS_UPLOAD,
                    ..
                })
            ),
            "{err:?}"
        );
    }
}
