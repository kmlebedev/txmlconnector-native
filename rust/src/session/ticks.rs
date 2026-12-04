//! Port of `native/session/ticks.go`: the tick feed requests (PDF 3.19). RQ_SUBSCRIBE_TICKS
//! toggles the feed, RQ_TICKS is a direct reply-frame poll (docs/protocol/history.md).

use tokio::io::{AsyncRead, AsyncWrite};

use super::login::Conn;
use crate::wire::Writer;
use crate::{Error, Result};

/// RQ_SUBSCRIBE_TICKS.
pub(crate) const RQ_SUBSCRIBE_TICKS: u8 = 120;
/// RQ_TICKS.
pub(crate) const RQ_TICKS: u8 = 13;

/// One {W secid, W board, G tradeno} element of a tick request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TickItem {
    pub(crate) sec_id: u16,
    pub(crate) board: u16,
    pub(crate) trade_no: i64,
}

/// Builds B filter; { W secid; W board; G tradeno }* (S for RQ_SUBSCRIBE_TICKS, D for the shared
/// RQ_TICKS builder). The caller passes the items in wire order; the DLL writes its list in
/// reverse XML order.
pub(crate) fn ticks_payload(filter: bool, items: &[TickItem]) -> Vec<u8> {
    let mut w = Writer::new();
    w.byte(u8::from(filter));
    for item in items {
        w.uint16(item.sec_id);
        w.uint16(item.board);
        w.int64(item.trade_no);
    }
    w.into_bytes()
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Conn<S> {
    /// Sends RQ_SUBSCRIBE_TICKS and expects an empty reply.
    pub(crate) async fn subscribe_ticks(&mut self, payload: &[u8]) -> Result<()> {
        self.request(RQ_SUBSCRIBE_TICKS, payload)
            .await
            .map_err(|e| e.context("RQ_SUBSCRIBE_TICKS"))?;
        Ok(())
    }

    /// Sends RQ_TICKS and returns its reply payload (parsed by `records`).
    pub(crate) async fn poll_ticks(&mut self, payload: &[u8]) -> Result<Vec<u8>> {
        self.request(RQ_TICKS, payload)
            .await
            .map_err(|e| e.context("RQ_TICKS"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::testsupport::conn_answering;
    use super::*;

    /// Pins the RQ_SUBSCRIBE_TICKS payloads of the live r15/r16 captures (S): B filter then
    /// {W secid, W board, G tradeno} per item.
    #[test]
    fn ticks_payload_matches_dll() {
        let item = |sec_id, board| TickItem {
            sec_id,
            board,
            trade_no: 0,
        };
        let cases = [
            ("one", true, vec![item(26, 37)], "01001a002500"),
            (
                "three",
                false,
                vec![item(26, 37), item(379, 37), item(20583, 42)],
                "00001a002500017b0025005067002a00",
            ),
        ];
        for (name, filter, items, want) in cases {
            assert_eq!(hex::encode(ticks_payload(filter, &items)), want, "{name}");
        }
        assert_eq!((RQ_SUBSCRIBE_TICKS, RQ_TICKS), (120, 13));
    }

    #[tokio::test]
    async fn ticks_requests() {
        let (mut c, srv) = conn_answering(vec![]);
        c.subscribe_ticks(&ticks_payload(true, &[])).await.unwrap();
        let f = srv.await.unwrap();
        assert_eq!((f.typ, f.payload), (120, vec![1]));
        let (mut c, srv) = conn_answering(vec![5, 6]);
        assert_eq!(c.poll_ticks(&[0]).await.unwrap(), [5, 6]);
        assert_eq!(srv.await.unwrap().typ, 13);
    }
}
