//! Port of `native/session/makecondown.go`: RQ_MAKE_COND_OWN, the request behind makeordown.

use tokio::io::{AsyncRead, AsyncWrite};

use super::login::Conn;
use crate::records::cp1251;
use crate::wire::{Reader, Writer};
use crate::{Error, Result};

/// RQ_MAKE_COND_OWN.
pub(crate) const RQ_MAKE_COND_OWN: u8 = 112;

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Conn<S> {
    /// Sends RQ_MAKE_COND_OWN (112): the payload is the packed transaction id (D:
    /// FUN_1803861e0; O: "10" for id 1). The reply is a C-string of up to 0x200 bytes; an empty
    /// reply or string is success (O: the DLL answers success="true" to an empty reply). A
    /// non-empty one is the server's CP1251 text, returned as [`Error::ServerText`].
    pub(crate) async fn make_cond_own(&mut self, transaction_id: i32) -> Result<()> {
        let mut w = Writer::new();
        w.int32(transaction_id);
        let reply = self
            .request(RQ_MAKE_COND_OWN, &w.into_bytes())
            .await
            .map_err(|e| e.context("RQ_MAKE_COND_OWN"))?;
        if reply.is_empty() {
            return Ok(());
        }
        let text = Reader::new(&reply)
            .string_bytes(0x200)
            .map_err(|e| Error::from(e).context("RQ_MAKE_COND_OWN invalid buffer"))?;
        if text.is_empty() {
            return Ok(());
        }
        Err(Error::ServerText(cp1251(text)))
    }
}

#[cfg(test)]
mod tests {
    use super::super::testsupport::conn_answering;
    use super::*;

    /// O: the payload is the packed transaction id ("10" for id 1); an empty reply or an empty
    /// string is success; a text is the server's message.
    #[tokio::test]
    async fn make_cond_own_replies() {
        assert_eq!(RQ_MAKE_COND_OWN, 112);
        let (mut c, srv) = conn_answering(vec![]);
        c.make_cond_own(1).await.unwrap();
        let f = srv.await.unwrap();
        assert_eq!((f.typ, hex::encode(f.payload)), (112, "10".to_owned()));

        let (mut c, _) = conn_answering(vec![0]);
        c.make_cond_own(1).await.unwrap();

        // CP1251 text "Ошибка".
        let (mut c, _) = conn_answering(vec![0xce, 0xf8, 0xe8, 0xe1, 0xea, 0xe0, 0]);
        let err = c.make_cond_own(1).await.unwrap_err();
        assert!(
            matches!(&err, Error::ServerText(m) if m == "Ошибка"),
            "{err}"
        );
        assert_eq!(err.to_string(), "Ошибка");

        // No terminating NUL.
        let (mut c, _) = conn_answering(vec![b'a']);
        let err = c.make_cond_own(1).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "RQ_MAKE_COND_OWN invalid buffer: wire: short buffer"
        );
    }
}
