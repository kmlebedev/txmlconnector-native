//! Port of `native/records/server_message.go`: the R_RES (0x0f) server
//! message.

use super::{RecordsError, Result, malformed, read_c_text};
use crate::wire::Reader;

/// One R_RES 0x0f body (RE-2 task-68): B trn_type, B trr_status, Z512 CP1251
/// C-string text, packed-L transactionid. Types 1/2 end there; other tails are
/// not recovered (I).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ServerMessage {
    pub(crate) r#type: u8,
    pub(crate) status: u8,
    /// Decoded to UTF-8.
    pub(crate) text: String,
    pub(crate) transaction_id: i64,
}

fn unknown() -> RecordsError {
    RecordsError::Unknown {
        tag: super::message::TAG_SERVER_MESSAGE,
        offset: 0,
    }
}

/// Decodes one 0x0f body.
pub(crate) fn parse_server_message(body: &[u8]) -> Result<ServerMessage> {
    let mut r = Reader::new(body);
    let ty = r.byte().map_err(|e| malformed("R_RES type", e))?;
    let status = r.byte().map_err(|e| malformed("R_RES status", e))?;
    let text = read_c_text(&mut r, 512, "R_RES text")?;
    let transaction_id = r.int64().map_err(|e| malformed("R_RES transactionid", e))?;
    if r.len() > 0 {
        return Err(unknown());
    }
    if (ty != 1 && ty != 2) || status == 4 {
        return Err(unknown());
    }
    Ok(ServerMessage {
        r#type: ty,
        status,
        text,
        transaction_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::RecordsError;
    use crate::wire::Writer;

    fn body(ty: u8, status: u8, text: &[u8], txid: i64) -> Vec<u8> {
        let mut w = Writer::new();
        w.byte(ty);
        w.byte(status);
        w.string_bytes(text, 512);
        w.int64(txid);
        w.into_bytes()
    }

    #[test]
    fn parse_server_message_fields_and_cp1251() {
        let m =
            parse_server_message(&body(2, 1, &[0xce, 0xf8, 0xe8, 0xe1, 0xea, 0xe0], 77)).unwrap();
        assert_eq!(
            (m.r#type, m.status, m.text.as_str(), m.transaction_id),
            (2, 1, "Ошибка", 77)
        );
    }

    #[test]
    fn parse_server_message_unrecovered_tails_are_unknown() {
        for b in [
            body(3, 1, b"x", 1),                     // type other than 1/2
            body(1, 4, b"x", 1),                     // status 4
            [body(1, 1, b"x", 1), vec![0]].concat(), // trailing bytes
        ] {
            let err = parse_server_message(&b).unwrap_err();
            assert!(
                matches!(err, RecordsError::Unknown { tag: 0x0f, .. }),
                "{err:?}"
            );
        }
        assert!(parse_server_message(&[]).is_err());
        assert!(parse_server_message(&[1, 1, b'x']).is_err());
    }
}
