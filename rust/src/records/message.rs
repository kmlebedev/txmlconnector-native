//! Port of `native/records/message.go`: R_MSG (0x01) and the R_SRVMSG tag.

use super::{RecordsError, Result, malformed, read_c_string, read_c_text};
use crate::wire::Reader;

/// R_MSG (0x01), unsized with variable C-strings (messages.md).
pub(crate) const TAG_MESSAGE: u8 = 0x01;
/// R_SRVMSG (0x0f): server text messages in CP1251 (RE-2 capture; the exact tail fields are I).
pub(crate) const TAG_SERVER_MESSAGE: u8 = 0x0f;

/// One R_MSG body: B flags, Z20 from, L packed date (server wall Unix seconds),
/// Z1024 text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RMsg {
    pub(crate) flags: u8,
    pub(crate) from: String,
    pub(crate) date: i64,
    pub(crate) text: String,
}

/// Decodes one R_MSG body; the sender and the text are cp1251 on the wire.
pub(crate) fn parse_rmsg(body: &[u8]) -> Result<RMsg> {
    let mut r = Reader::new(body);
    let flags = r.byte().map_err(|e| malformed("R_MSG flags", e))?;
    let from = read_c_text(&mut r, 20, "R_MSG from")?;
    let date = r.int32().map_err(|e| malformed("R_MSG date", e))?;
    let text = read_c_text(&mut r, 1024, "R_MSG text")?;
    if r.len() > 0 {
        return Err(RecordsError::Malformed(format!(
            "R_MSG: {} trailing bytes",
            r.len()
        )));
    }
    Ok(RMsg {
        flags,
        from,
        date: i64::from(date),
        text,
    })
}

/// Consumes one R_MSG body from the splitter reader.
pub(crate) fn skip_message(r: &mut Reader<'_>) -> Result<()> {
    r.byte().map_err(|e| malformed("R_MSG flags", e))?;
    read_c_string(r, 20).map_err(|e| RecordsError::Malformed(format!("R_MSG from: {e}")))?;
    r.int32().map_err(|e| malformed("R_MSG date", e))?;
    read_c_string(r, 1024).map_err(|e| RecordsError::Malformed(format!("R_MSG text: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::records;
    use crate::testutil::fixture;

    fn message_fixture() -> Vec<u8> {
        fixture("records/testdata/message-inject.hex")
    }

    // R_MSG is unsized with variable C-strings; both records of the fixture are
    // split and decoded field by field.
    #[test]
    fn message_records_split() {
        let (recs, err) = records(&message_fixture());
        assert!(err.is_none(), "Records: {err:?}");
        assert!(
            recs.len() == 2 && recs[0].tag == TAG_MESSAGE && recs[1].tag == TAG_MESSAGE,
            "records = {recs:?}"
        );
        for (i, rec) in recs.iter().enumerate() {
            let msg = parse_rmsg(&rec.body).unwrap_or_else(|e| panic!("parse_rmsg[{i}]: {e}"));
            let want_from = ["TESTUSER", "TESTURGENT"][i];
            let want_text = ["Test message text", "Urgent message text"][i];
            assert!(
                msg.from == want_from && msg.text == want_text && msg.date != 0,
                "msg[{i}] = {msg:?}"
            );
            if i == 0 {
                assert_eq!(msg.flags, 0, "msg[0] flags");
            }
            if i == 1 {
                assert_eq!(msg.flags, 1, "msg[1] flags");
            }
        }
    }

    // Short body, C-string without NUL and trailing data are explicit errors.
    #[test]
    fn message_parse_negatives() {
        assert!(parse_rmsg(&[]).is_err(), "empty body accepted");
        // flags + "AB" without NUL.
        assert!(
            parse_rmsg(&[0, b'A', b'B']).is_err(),
            "unterminated C-string accepted"
        );
        let mut body = message_fixture();
        body.push(0xff);
        let (recs, err) = records(&body);
        if err.is_some() {
            // The splitter sees the trailing byte as the next tag: it must not
            // silently swallow it either way.
            return;
        }
        for rec in &recs {
            if rec.tag == TAG_MESSAGE && parse_rmsg(&rec.body).is_err() {
                continue;
            }
        }
        panic!("trailing byte accepted");
    }

    // The text and sender are cp1251 on the wire (R8/R11).
    #[test]
    fn rmsg_decodes_cp1251() {
        let mut w = crate::wire::Writer::new();
        w.byte(1);
        w.string_bytes(&[0xd0, 0xe5, 0xe3], 20); // "Рег"
        w.int32(1762300000);
        w.string_bytes(&[0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2], 1024); // "Привет"
        let m = parse_rmsg(w.bytes()).unwrap();
        assert_eq!((m.from.as_str(), m.text.as_str()), ("Рег", "Привет"));
        assert_eq!(m.date, 1762300000);
        let mut trailing = w.into_bytes();
        trailing.push(0);
        assert!(parse_rmsg(&trailing).is_err(), "trailing byte accepted");
    }
}
