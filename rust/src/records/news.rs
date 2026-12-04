//! Port of the splitter part of `native/records/news.go`. R_NEWS (0x35) and
//! R_NEWS_UPLOAD (0x36) are unsized records with variable C-strings (no zero
//! padding): the splitter walks the fields to find the end (news.md, D/O).
//! The typed decoders belong to a later task.

use super::{RecordsError, Result, malformed, read_c_string};
use crate::wire::Reader;

/// R_NEWS.
pub(crate) const TAG_NEWS: u8 = 0x35;
/// R_NEWS_UPLOAD.
pub(crate) const TAG_NEWS_UPLOAD: u8 = 0x36;

fn cstr(r: &mut Reader<'_>, max: usize, ctx: &str) -> Result<()> {
    read_c_string(r, max)
        .map(|_| ())
        .map_err(|e| RecordsError::Malformed(format!("{ctx}: {e}")))
}

fn skip_news_header_fields(r: &mut Reader<'_>) -> Result<()> {
    r.int32().map_err(|e| malformed("R_NEWS id", e))?;
    r.int32().map_err(|e| malformed("R_NEWS timestamp", e))?;
    cstr(r, 16, "R_NEWS source")?;
    cstr(r, 128, "R_NEWS title")?;
    r.byte().map_err(|e| malformed("R_NEWS flag", e))?;
    Ok(())
}

/// Consumes one 0x35/0x36 record body from the splitter reader.
pub(crate) fn skip_news(tag: u8, r: &mut Reader<'_>) -> Result<()> {
    match tag {
        TAG_NEWS => skip_news_header_fields(r),
        TAG_NEWS_UPLOAD => {
            let flags = r.byte().map_err(|e| malformed("R_NEWS_UPLOAD flags", e))?;
            if flags & 1 != 0 {
                skip_news_header_fields(r)?;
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
                        return Err(RecordsError::Unknown {
                            tag: TAG_NEWS_UPLOAD,
                            offset: 0,
                        });
                    }
                    return r
                        .skip(size as usize)
                        .map_err(|e| malformed("R_NEWS_UPLOAD package", e));
                }
                // S flags=2: L id, 4 unknown bytes, then int32+zlib package.
                // Go locates the zlib stream end by decoding it
                // (newsBodyPackageLen); that needs a zlib decoder, which the
                // news task will add together with the typed R_NEWS_UPLOAD
                // decoder. Until then the record is reported explicitly instead
                // of being guessed at.
                return Err(RecordsError::Unknown {
                    tag: TAG_NEWS_UPLOAD,
                    offset: 0,
                });
            }
            Ok(())
        }
        _ => Err(RecordsError::Malformed(format!(
            "R_NEWS: unexpected tag {tag:#x}"
        ))),
    }
}
