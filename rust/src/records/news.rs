//! Port of `native/records/news.go`. R_NEWS (0x35) and R_NEWS_UPLOAD (0x36)
//! are unsized records with variable C-strings (no zero padding): the
//! splitter walks the fields to find the end (news.md, D/O).
//!
//! The S flags=2 body is an int32 size plus a zlib stream with no length
//! prefix: the splitter finds its end by inflating it ([`crate::zlib`] keeps
//! Go's `compress/zlib` byte accounting), and [`unpack_news_body`] returns the
//! text.

use super::{RecordsError, Result, malformed, read_c_text};
use crate::wire::Reader;
use crate::zlib::{self, Stage};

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
    RecordsError::unknown(TAG_NEWS_UPLOAD, 0)
}

/// Returns the length of an S flags=2 package (int32 uncompressed size + zlib
/// stream) after the fixed unknown 4-byte field. The zlib stream end is
/// located by decoding it; an invalid stream is an explicit unknown-record
/// error (with the zlib error as detail), never a silent "consume the rest"
/// fallback.
fn news_body_package_len(rest: &[u8]) -> Result<usize> {
    let detail = |what: String| RecordsError::Unknown {
        tag: TAG_NEWS_UPLOAD,
        offset: 0,
        detail: what,
    };
    if rest.len() < 8 {
        return Err(detail(format!(
            "R_NEWS_UPLOAD package is {} bytes",
            rest.len()
        )));
    }
    let got = zlib::inflate(&rest[4..], None)
        .map_err(|f| detail(format!("R_NEWS_UPLOAD zlib: {}", f.error)))?;
    Ok(4 + got.consumed)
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
    // Go reads through an io.LimitReader of expected+1 bytes: a longer stream is a size
    // mismatch, not an unbounded inflate.
    let body = zlib::inflate(&pkg[4..], Some(expected as usize + 1)).map_err(|f| {
        let what = match f.stage {
            Stage::Open => "news package zlib",
            Stage::Read => "news package inflate",
        };
        RecordsError::Malformed(format!("{what}: {}", f.error))
    })?;
    if body.data.len() != expected as usize {
        return Err(RecordsError::Malformed(format!(
            "news package: uncompressed {} bytes, header says {expected}",
            body.data.len()
        )));
    }
    Ok(body.data)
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
    // padding), not by a size prefix.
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

    // flags=1 (header only) has no package.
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

    fn zlib_pack(data: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(data).unwrap();
        let mut pkg = (data.len() as u32).to_le_bytes().to_vec();
        pkg.extend(z.finish().unwrap());
        pkg
    }

    // The S flags=2 package splits where the zlib stream ends (Go
    // newsBodyPackageLen): a following record is not swallowed.
    #[test]
    fn news_upload_flags2_splits_like_go() {
        let pkg = zlib_pack(b"flags two body");
        let mut w = Writer::new();
        w.byte(2);
        w.int32(7);
        w.raw(&[0u8; 4]);
        w.raw(&pkg);
        let mut stream = vec![TAG_NEWS_UPLOAD];
        stream.extend(w.bytes());
        stream.extend([0x18, 0x01]);
        let (recs, err) = records(&stream);
        assert!(err.is_none(), "{err:?}");
        assert!(
            recs.len() == 2 && recs[0].tag == TAG_NEWS_UPLOAD && recs[1].tag == 0x18,
            "{recs:?}"
        );
        let up = parse_news_upload(&recs[0].body).unwrap();
        assert_eq!(up.package, pkg);
        assert_eq!(unpack_news_body(&up.package).unwrap(), b"flags two body");
    }

    // S capture: the R_NEWS_UPLOAD flags=2 record of the live injection is
    // split exactly (Go client_news_body_test.go consumes it); the records of
    // the same payload after it stay aligned, also with a trailing 0x18.
    #[test]
    fn news_body_live_fixture_splits() {
        let live = fixture("records/testdata/news-body-live-inject.hex");
        assert_eq!(live[0], TAG_NEWS_UPLOAD);
        let (recs, err) = records(&live);
        assert!(err.is_none(), "{err:?}");
        assert_eq!(recs[0].tag, TAG_NEWS_UPLOAD);
        assert!(
            recs.len() > 1 && recs[1].tag == 0x5e,
            "{} records",
            recs.len()
        );
        let up = parse_news_upload(&recs[0].body).unwrap();
        assert!(up.has_id && up.flags == 2, "{up:?}");
        let body = unpack_news_body(&up.package).unwrap();
        assert!(!body.is_empty());
        // The package is the whole record: id (4) + unknown (4) + package.
        assert_eq!(recs[0].body.len(), 1 + 4 + 4 + up.package.len());
        let mut with_next = live.clone();
        with_next.extend([0x18, 0x01]);
        let (recs2, err) = records(&with_next);
        assert!(err.is_none(), "{err:?}");
        assert!(
            recs2.len() == recs.len() + 1 && recs2.last().unwrap().tag == 0x18,
            "{recs2:?}"
        );
    }

    // A short or invalid zlib stream is the unknown-record error with the
    // zlib error as detail, never a silent consume of the rest.
    #[test]
    fn news_upload_flags2_bad_zlib_is_unknown_with_detail() {
        let good = zlib_pack(b"flags two body");
        let build = |pkg: &[u8]| {
            let mut w = Writer::new();
            w.byte(2);
            w.int32(7);
            w.raw(&[0u8; 4]);
            w.raw(pkg);
            let mut stream = vec![TAG_NEWS_UPLOAD];
            stream.extend(w.bytes());
            stream
        };
        let cases: [(Vec<u8>, &str); 5] = [
            (vec![0, 0, 0, 0], "R_NEWS_UPLOAD package is 4 bytes"),
            (
                vec![0, 0, 0, 0, 0x78, 0x9c, 0x07, 0, 0, 0, 0, 0],
                "R_NEWS_UPLOAD zlib: flate: corrupt input",
            ),
            (
                vec![1, 2, 3, 4, 5, 6, 7, 8],
                "R_NEWS_UPLOAD zlib: zlib: invalid header",
            ),
            (
                good[..good.len() - 6].to_vec(),
                "R_NEWS_UPLOAD zlib: unexpected EOF",
            ),
            (
                {
                    let mut bad = good.clone();
                    *bad.last_mut().unwrap() ^= 1;
                    bad
                },
                "R_NEWS_UPLOAD zlib: zlib: invalid checksum",
            ),
        ];
        for (pkg, want) in cases {
            let (_, err) = records(&build(&pkg));
            let Some(RecordsError::Unknown {
                tag, ref detail, ..
            }) = err
            else {
                panic!("{want}: err = {err:?}, want Unknown");
            };
            assert_eq!(tag, TAG_NEWS_UPLOAD);
            assert!(detail.starts_with(want), "detail {detail:?}, want {want:?}");
            assert!(
                err.as_ref().unwrap().to_string().ends_with(detail.as_str()),
                "the text keeps the detail: {err:?}"
            );
        }
    }

    // Truncating a flags=2 record anywhere never panics and never yields a
    // body (parse_any is the tag dispatch).
    #[test]
    fn truncated_zlib_bodies_through_parse_any() {
        let live = fixture("records/testdata/news-body-live-inject.hex");
        let (recs, _) = records(&live);
        let first = recs[0].body.len() + 1;
        for cut in 1..first {
            let (got, err) = records(&live[..cut]);
            assert!(
                err.is_some() && got.is_empty(),
                "cut {cut}: {err:?} {got:?}"
            );
        }
        for cut in 0..recs[0].body.len() {
            let _ = crate::records::parse_any(TAG_NEWS_UPLOAD, &recs[0].body[..cut], None);
        }
    }

    // unpack_news_body errors keep the Go texts.
    #[test]
    fn unpack_news_body_errors() {
        let good = zlib_pack(b"flags two body");
        let msg = |pkg: &[u8]| unpack_news_body(pkg).unwrap_err().to_string();
        assert_eq!(msg(&[1, 2, 3]), "news package: 3 bytes, need at least 8");
        assert_eq!(
            msg(&[0xff, 0xff, 0xff, 0x7f, 0, 0, 0, 0]),
            "news package: suspicious uncompressed size 2147483647"
        );
        assert_eq!(
            msg(&[5, 0, 0, 0, 1, 2, 3, 4]),
            "news package zlib: zlib: invalid header"
        );
        assert_eq!(
            msg(&good[..good.len() - 2]),
            "news package inflate: unexpected EOF"
        );
        let mut wrong = good.clone();
        wrong[0] = 3;
        assert_eq!(
            msg(&wrong),
            "news package: uncompressed 4 bytes, header says 3"
        );
        wrong[0] = 99;
        assert_eq!(
            msg(&wrong),
            "news package: uncompressed 14 bytes, header says 99"
        );
    }
}
