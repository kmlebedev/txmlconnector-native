//! Port of `native/session/limits.go`: RQ_CLIENT_LIMITS.

use tokio::io::{AsyncRead, AsyncWrite};

use super::login::Conn;
use crate::wire::Writer;
use crate::{Error, Result};

/// RQ_CLIENT_LIMITS (43). The request payload is one packed L client_id (limits.md, D+O); the
/// reply is the limits stream.
pub(crate) const RQ_CLIENT_LIMITS: u8 = 43;

/// Builds the RQ_CLIENT_LIMITS payload.
pub(crate) fn client_limits_request(client_id: i64) -> Vec<u8> {
    let mut w = Writer::new();
    w.int32(client_id as i32);
    w.into_bytes()
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Conn<S> {
    /// Sends RQ_CLIENT_LIMITS and returns the reply payload.
    pub(crate) async fn client_limits(&mut self, client_id: i64) -> Result<Vec<u8>> {
        self.request(RQ_CLIENT_LIMITS, &client_limits_request(client_id))
            .await
            .map_err(|e| e.context("RQ_CLIENT_LIMITS"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::testsupport::conn_answering;
    use super::*;

    #[tokio::test]
    async fn client_limits_round_trip() {
        assert_eq!(RQ_CLIENT_LIMITS, 43);
        assert_eq!(hex::encode(client_limits_request(1)), "10");
        let (mut c, srv) = conn_answering(vec![1, 2, 3]);
        assert_eq!(c.client_limits(1).await.unwrap(), [1, 2, 3]);
        let f = srv.await.unwrap();
        assert_eq!((f.typ, f.payload), (43, vec![0x10]));
    }

    #[tokio::test]
    async fn client_limits_error_has_the_go_prefix() {
        let (client, server) = tokio::io::duplex(64);
        drop(server);
        let mut c =
            crate::session::login::Conn::for_test(client, std::time::Duration::from_secs(1));
        let err = c.client_limits(1).await.unwrap_err();
        assert!(err.to_string().starts_with("RQ_CLIENT_LIMITS: "), "{err}");
        assert!(err.is_transport());
    }
}
