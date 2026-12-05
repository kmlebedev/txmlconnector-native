//! Port of `native/session/options.go`: option requests (options.md, D+O). The 153 and 151
//! senders have the server-version gate 0x45 ("Unsupported request."); 150 has no gate (D). The
//! field location symbolStore+0x694 is not recovered (I), so the client cannot apply the gate
//! up front and relies on the server reply.

use tokio::io::{AsyncRead, AsyncWrite};

use super::changepwd::read_c_string_limit;
use super::login::Conn;
use crate::records::cp1251;
use crate::wire::{Reader, Writer};
use crate::{Error, Result};

/// RQ_OPTION_FAMILIES.
pub(crate) const RQ_OPTION_FAMILIES: u8 = 149;
/// RQ_FAMILIY_OPTIONS (DLL spelling).
#[cfg(test)]
pub(crate) const RQ_FAMILIY_OPTIONS: u8 = 150;
/// RQ_CERTAIN_OPTIONS.
pub(crate) const RQ_CERTAIN_OPTIONS: u8 = 151;
/// RQ_FAMILY_STRIKES.
pub(crate) const RQ_FAMILY_STRIKES: u8 = 153;
/// The server-version gate of 153 and 151.
#[cfg(test)]
pub(crate) const SERVER_VERSION_GATE: u8 = 0x45;

/// The lowest server protocol (PRO# of the RQ_PWD reply, `Info::protocol`) for which the DLL
/// sends RQ_FAMILY_STRIKES and RQ_CERTAIN_OPTIONS: FUN_180257680 stores PRO# at +0x694 and
/// FUN_1803b9950/FUN_1803b9cd0 refuse while it is below 0x45 (D; S on demo, PRO#=68: neither
/// request reached the server).
pub(crate) const OPTIONS_MIN_PROTOCOL: u16 = 0x45;

/// The DLL refusal of a request the server protocol does not support.
pub(crate) fn unsupported_request() -> Error {
    Error::Unsupported("Unsupported request.".into())
}

/// W secid (O: 001a for SBER).
pub(crate) fn option_families_payload(sec_id: u16) -> Vec<u8> {
    let mut w = Writer::new();
    w.uint16(sec_id);
    w.into_bytes()
}

/// W secid + packed L family id (D).
pub(crate) fn family_strikes_payload(sec_id: u16, family_id: i64) -> Vec<u8> {
    let mut w = Writer::new();
    w.uint16(sec_id);
    w.int32(family_id as i32);
    w.into_bytes()
}

/// W secid + Z6 string + two packed L values (D).
#[cfg(test)]
pub(crate) fn family_options_payload(sec_id: u16, text: &str, first: i64, second: i64) -> Vec<u8> {
    let mut w = Writer::new();
    w.uint16(sec_id);
    w.string(text, 6);
    w.int32(first as i32);
    w.int32(second as i32);
    w.into_bytes()
}

/// The Z25 opt_code stream of RQ_CERTAIN_OPTIONS (D: one C-string per requested option, no
/// separators observed).
pub(crate) fn certain_options_payload(opt_codes: &[&str]) -> Vec<u8> {
    let mut w = Writer::new();
    for code in opt_codes {
        w.string(code, 25);
    }
    w.into_bytes()
}

/// Decodes the C-string reply (up to 0x200 bytes): payload 0x00 is an empty C-string = success;
/// a non-empty one is the DLL `<message>` text (O for 149: 00 -> success, "No families" ->
/// error). A zero-length reply is the DLL "incorrect buffer" failure, not success.
pub(crate) fn options_reply(payload: &[u8]) -> Result<String> {
    if payload.is_empty() {
        return Err(Error::Protocol("incorrect server buffer".into()));
    }
    let mut r = Reader::new(payload);
    let message = read_c_string_limit(&mut r, 0x200).map_err(|e| e.context("options reply"))?;
    if r.len() > 0 {
        return Err(Error::Protocol(format!("{} trailing bytes", r.len())).context("options reply"));
    }
    Ok(cp1251(&message))
}

fn options_reply_error(payload: &[u8]) -> Result<()> {
    if payload.is_empty() {
        return Ok(()); // S: 151 answered with an empty payload, DLL success
    }
    let message = options_reply(payload)?;
    if message.is_empty() {
        Ok(())
    } else {
        Err(Error::ServerText(message))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Conn<S> {
    /// Sends RQ_OPTION_FAMILIES (149, no version gate).
    pub(crate) async fn option_families(&mut self, sec_id: u16) -> Result<()> {
        let reply = self
            .request(RQ_OPTION_FAMILIES, &option_families_payload(sec_id))
            .await
            .map_err(|e| e.context("RQ_OPTION_FAMILIES"))?;
        options_reply_error(&reply)
    }

    /// Sends RQ_FAMILY_STRIKES (153, gate 0x45 on the DLL side).
    pub(crate) async fn family_strikes(&mut self, sec_id: u16, family_id: i64) -> Result<()> {
        let reply = self
            .request(
                RQ_FAMILY_STRIKES,
                &family_strikes_payload(sec_id, family_id),
            )
            .await
            .map_err(|e| e.context("RQ_FAMILY_STRIKES"))?;
        options_reply_error(&reply)
    }

    /// Sends RQ_FAMILIY_OPTIONS (150, no 0x45 gate). The connector command for 150 is not
    /// wired yet (options.md I).
    #[cfg(test)]
    pub(crate) async fn family_options(
        &mut self,
        sec_id: u16,
        text: &str,
        first: i64,
        second: i64,
    ) -> Result<()> {
        let reply = self
            .request(
                RQ_FAMILIY_OPTIONS,
                &family_options_payload(sec_id, text, first, second),
            )
            .await
            .map_err(|e| e.context("RQ_FAMILIY_OPTIONS"))?;
        options_reply_error(&reply)
    }

    /// Sends RQ_CERTAIN_OPTIONS (151, gate 0x45).
    pub(crate) async fn certain_options(&mut self, opt_codes: &[&str]) -> Result<()> {
        let reply = self
            .request(RQ_CERTAIN_OPTIONS, &certain_options_payload(opt_codes))
            .await
            .map_err(|e| e.context("RQ_CERTAIN_OPTIONS"))?;
        options_reply_error(&reply)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testsupport::conn_answering;
    use super::*;
    use crate::testutil::fixture;
    use crate::wire::Writer;

    /// RQ_OPTION_FAMILIES 149 is W secid (O fixture 001a for SBER).
    #[test]
    fn option_families_payload_matches_dll() {
        assert_eq!(
            option_families_payload(26),
            fixture("records/testdata/option-families-request.hex")
        );
    }

    /// Empty C-string -> success, non-empty -> DLL `<message>`.
    #[test]
    fn options_reply_test() {
        let ok = fixture("records/testdata/option-families-reply-ok.hex");
        assert_eq!(options_reply(&ok).unwrap(), "");
        let err = options_reply(&[]).unwrap_err();
        assert_eq!(err.to_string(), "incorrect server buffer");
        let msg = fixture("records/testdata/option-families-reply-error.hex");
        assert_eq!(options_reply(&msg).unwrap(), "No families");
        assert!(options_reply(&[0x41, 0xff]).is_err());
        assert_eq!(
            options_reply(&[0, 0]).unwrap_err().to_string(),
            "options reply: 1 trailing bytes"
        );
    }

    /// Pins the D builders of 153/150/151.
    #[test]
    fn options_payloads_d() {
        let mut w = Writer::new();
        w.uint16(26);
        w.int32(5);
        assert_eq!(family_strikes_payload(26, 5), w.into_bytes());
        let mut w = Writer::new();
        w.uint16(26);
        w.string("FAM", 6);
        w.int32(1);
        w.int32(2);
        assert_eq!(family_options_payload(26, "FAM", 1, 2), w.into_bytes());
        let mut w = Writer::new();
        w.string("OPT1", 25);
        w.string("OPT2", 25);
        assert_eq!(certain_options_payload(&["OPT1", "OPT2"]), w.into_bytes());
        assert_eq!(
            (
                RQ_OPTION_FAMILIES,
                RQ_FAMILIY_OPTIONS,
                RQ_CERTAIN_OPTIONS,
                RQ_FAMILY_STRIKES
            ),
            (149, 150, 151, 153)
        );
        assert_eq!((SERVER_VERSION_GATE, OPTIONS_MIN_PROTOCOL), (0x45, 0x45));
    }

    /// An empty RQ_CERTAIN_OPTIONS reply is success: S (production 2026-11-05) the server
    /// answered 151 with len=0 and the DLL returned success="true"; the option itself arrives
    /// as an R_SEC_NEW record (`<securities>`).
    #[test]
    fn options_empty_reply_is_success() {
        options_reply_error(&[]).unwrap();
    }

    #[tokio::test]
    async fn option_requests() {
        let (mut c, srv) = conn_answering(vec![0]);
        c.option_families(26).await.unwrap();
        assert_eq!(srv.await.unwrap().typ, 149);
        let (mut c, srv) = conn_answering(b"No families\0".to_vec());
        let err = c.family_strikes(26, 5).await.unwrap_err();
        assert!(
            matches!(&err, Error::ServerText(m) if m == "No families"),
            "{err}"
        );
        assert_eq!(srv.await.unwrap().typ, 153);
        let (mut c, srv) = conn_answering(vec![]);
        c.certain_options(&["OPT1"]).await.unwrap();
        assert_eq!(srv.await.unwrap().typ, 151);
        let (mut c, srv) = conn_answering(vec![]);
        c.family_options(26, "FAM", 1, 2).await.unwrap();
        assert_eq!(srv.await.unwrap().typ, 150);
        let (mut c, _) = conn_answering(vec![0x41, 0xff]);
        let err = c.option_families(26).await.unwrap_err();
        assert!(
            err.to_string().starts_with("options reply: C-string"),
            "{err}"
        );
    }

    #[test]
    fn unsupported_request_text() {
        assert_eq!(unsupported_request().to_string(), "Unsupported request.");
    }
}
