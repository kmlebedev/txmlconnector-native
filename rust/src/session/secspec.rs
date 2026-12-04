//! Port of `native/session/secspec.go`: RQ_SEC_SPEC.

use tokio::io::{AsyncRead, AsyncWrite};

use super::login::{Conn, RQ_SEC_SPEC};
use crate::wire::Writer;
use crate::{Error, Result};

/// Builds RQ_SEC_SPEC (15): a plain list of W secids, no counter or terminator (RE-1
/// FUN_1803bac90; S: the r12 batch probe payload 5067017b001a is the DLL's reverse order of the
/// XML subscription elements).
pub(crate) fn sec_spec_request(sec_ids: &[u16]) -> Vec<u8> {
    let mut w = Writer::new();
    for &id in sec_ids {
        w.uint16(id);
    }
    w.into_bytes()
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Conn<S> {
    /// Sends RQ_SEC_SPEC and returns the reply payload (the spec records are parsed by
    /// `records`). An empty list sends nothing.
    pub(crate) async fn sec_spec(&mut self, sec_ids: &[u16]) -> Result<Vec<u8>> {
        if sec_ids.is_empty() {
            return Ok(Vec::new());
        }
        self.request(RQ_SEC_SPEC, &sec_spec_request(sec_ids))
            .await
            .map_err(|e| e.context("RQ_SEC_SPEC"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::testsupport::conn_answering;
    use super::*;
    use crate::testutil::fixture;

    /// Checks the RQ_SEC_SPEC request of the r12 batch probe: a plain W secid list, no counter
    /// or terminator (S). The DLL sends the list in the reverse order of the XML elements.
    #[test]
    fn sec_spec_payload_matches_dll() {
        assert_eq!(
            sec_spec_request(&[20583, 379, 26]),
            fixture("testdata/secspec-request.hex")
        );
    }

    #[tokio::test]
    async fn sec_spec_round_trip() {
        let (client, _server) = tokio::io::duplex(64);
        let mut c =
            crate::session::login::Conn::for_test(client, std::time::Duration::from_secs(1));
        // An empty list sends nothing.
        assert!(c.sec_spec(&[]).await.unwrap().is_empty());
        assert_eq!(c.last_seq(), 0);
        let (mut c, srv) = conn_answering(vec![9, 9]);
        assert_eq!(c.sec_spec(&[26]).await.unwrap(), [9, 9]);
        assert_eq!(srv.await.unwrap().payload, [0x00, 0x1a]);
    }
}
