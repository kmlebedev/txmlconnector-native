//! Port of `native/session/history.go`: candle history requests (PDF 3.7).

use tokio::io::{AsyncRead, AsyncWrite};

use super::login::Conn;
use crate::Result;
use crate::wire::Writer;

/// RQ_HISTORY.
#[cfg(any(test, feature = "testserver"))]
pub(crate) const RQ_HISTORY: u8 = 11;
/// RQ_HISTORY_EXT, the one the DLL sends live.
pub(crate) const RQ_HISTORY_EXT: u8 = 148;

/// Builds the RQ_HISTORY_EXT body the DLL sends (live payloads 01 001a 0025 01 000a 18 00 for
/// count 10 and ...03e8... for count 1000): B reset, W secid, W board, B period, W count,
/// L -1, L 0.
pub(crate) fn history_ext_payload(
    reset: bool,
    sec_id: u16,
    board: u16,
    period: u8,
    count: u16,
) -> Vec<u8> {
    let mut w = Writer::new();
    w.byte(u8::from(reset));
    w.uint16(sec_id);
    w.uint16(board);
    w.byte(period);
    w.uint16(count);
    w.int32(-1);
    w.int32(0);
    w.into_bytes()
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Conn<S> {
    /// Sends RQ_HISTORY_EXT; the server replies with an empty payload and streams the candles
    /// through RQ_MAIN (S).
    pub(crate) async fn history_ext(&mut self, payload: &[u8]) -> Result<()> {
        self.request(RQ_HISTORY_EXT, payload)
            .await
            .map_err(|e| e.context("RQ_HISTORY_EXT"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the RQ_HISTORY_EXT payloads of the live captures: count 10 -> 01 001a 0025 01 000a
    /// 18 00, count 1000 -> ...03e8....
    #[test]
    fn history_payload_matches_dll() {
        for (count, want) in [
            (10u16, "01001a002501000a1800"),
            (1000, "01001a00250103e81800"),
        ] {
            assert_eq!(
                hex::encode(history_ext_payload(true, 26, 37, 1, count)),
                want
            );
        }
        assert_eq!(
            hex::encode(history_ext_payload(false, 26, 37, 1, 10)),
            "00001a002501000a1800"
        );
        assert_eq!((RQ_HISTORY, RQ_HISTORY_EXT), (11, 148));
    }
}
