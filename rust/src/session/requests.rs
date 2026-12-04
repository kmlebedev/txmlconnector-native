//! Port of `native/session/requests.go`: the base requests of an authenticated connection.

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use super::login::{Conn, RQ_LOGOUT, RQ_MAIN, RQ_STARTUP, RQ_SUBSCRIBE, RQ_TIME};
use crate::model::Timestamp;
use crate::wire::{self, Reader, Writer};
use crate::{Error, Result};

/// Mirrors FUN_18038d7d0: when the packet size (65520) minus the received RQ_MAIN length is
/// below 500, the DLL polls again at once.
const MAIN_FULL_THRESHOLD: usize = 500;

/// The RQ_TIME reply (FUN_1803b7ca0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServerTime {
    /// The server wall-clock time; the DLL logs it as server local time (MSK on the Finam demo
    /// server), so it carries no zone of its own.
    pub(crate) wall: Timestamp,
    /// The 16-byte timezone block that follows. Bytes 0..1 held -180 (i16 LE, minutes) on the
    /// demo server; the rest is not decoded.
    pub(crate) zone: [u8; 16],
}

/// One RQ_MAIN reply: a sequence of tagged event records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MainReply {
    pub(crate) flags: u8,
    pub(crate) payload: Vec<u8>,
    /// The reply filled the buffer, so the server likely has more queued events and the caller
    /// should poll again without delay.
    pub(crate) more: bool,
}

// RQ_SUBSCRIBE mask bits (FUN_180359140). Each item carries the full desired subscription
// state of one security on one board; 0 unsubscribes.
/// `<quotations>`, seen on the demo server.
pub(crate) const SUB_QUOTATIONS: u8 = 0x01;
/// `<quotes>` (S r10: payloads 0x02 and 0x06 alltrades+quotes).
pub(crate) const SUB_QUOTES: u8 = 0x02;
/// `<alltrades>`, seen on the demo server.
pub(crate) const SUB_ALL_TRADES: u8 = 0x04;

/// One security in RQ_SUBSCRIBE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SubscribeItem {
    pub(crate) sec_id: u16,
    /// Board number from RQ_STARTUP.
    pub(crate) board: u16,
    pub(crate) mask: u8,
}

fn parse_time(p: &[u8]) -> Result<ServerTime> {
    let mut r = Reader::new(p);
    let secs = r
        .int32()
        .map_err(|e| Error::Protocol(format!("RQ_TIME: {e}")))?;
    let zone = r
        .raw(16)
        .map_err(|e| Error::Protocol(format!("RQ_TIME timezone: {e}")))?;
    Ok(ServerTime {
        wall: Timestamp::from_unix_nanos(i64::from(secs as u32) * 1_000_000_000),
        zone: zone.try_into().expect("16 bytes"),
    })
}

/// Builds RQ_SUBSCRIBE: W secid, W board, B mask per item.
pub(crate) fn subscribe_payload(items: &[SubscribeItem]) -> Vec<u8> {
    let mut w = Writer::new();
    for it in items {
        w.uint16(it.sec_id);
        w.uint16(it.board);
        w.byte(it.mask);
    }
    w.into_bytes()
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Conn<S> {
    /// Sends RQ_TIME.
    pub(crate) async fn time(&mut self) -> Result<ServerTime> {
        parse_time(&self.request(RQ_TIME, &[]).await?)
    }

    /// Sends RQ_STARTUP and returns the raw reply (markets, boards and other dictionaries; use
    /// `records::parse_startup`).
    pub(crate) async fn startup(&mut self) -> Result<Vec<u8>> {
        self.request(RQ_STARTUP, &[]).await
    }

    /// Sends RQ_MAIN (empty request) and returns the queued events.
    pub(crate) async fn main(&mut self) -> Result<MainReply> {
        let f = self.request_frame(RQ_MAIN, &[]).await?;
        Ok(MainReply {
            more: wire::CLIENT_BUFFER_SIZE + wire::HEADER_SIZE
                < f.payload.len() + MAIN_FULL_THRESHOLD,
            flags: f.flags,
            payload: f.payload,
        })
    }

    /// Sends RQ_LOGOUT and closes the connection. The DLL does not wait for a reply
    /// (FUN_18038d720) and the demo server sends none.
    pub(crate) async fn logout(mut self) -> Result<()> {
        let sent = self.send_only(RQ_LOGOUT, &[]).await;
        let closed = self.close().await;
        sent.and(closed)
    }

    /// Sends RQ_SUBSCRIBE; the server answers with an empty payload and streams the data
    /// through RQ_MAIN.
    pub(crate) async fn subscribe(&mut self, items: &[SubscribeItem]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        self.request(RQ_SUBSCRIBE, &subscribe_payload(items))
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, duplex};

    use super::*;
    use crate::wire::{Direction, Frame, KIND_REPLY, KIND_REQUEST, Keys};

    /// RQ_TIME reply payload from the Finam demo server (sent unencrypted, flags 0x82); the DLL
    /// logged it as "Server time:3/11/2026 21:03:03".
    #[test]
    fn parse_time_from_demo_server() {
        let p = hex::decode("74c0a4ae064cff0000c4ff00000000000000000000").unwrap();
        let st = parse_time(&p).unwrap();
        assert_eq!(st.wall, Timestamp::from_civil(2026, 11, 3, 21, 3, 3, 0));
        let bias = i16::from_le_bytes([st.zone[0], st.zone[1]]);
        assert_eq!(bias, -180);
    }

    #[tokio::test]
    async fn main_reports_full_buffer() {
        for n in [0usize, 65020, 65021, wire::CLIENT_BUFFER_SIZE] {
            let (client, mut server) = duplex(1 << 18);
            let mut c = Conn::for_test(client, Duration::from_secs(1));
            let srv = tokio::spawn(async move {
                Keys::default_keys()
                    .decode(Direction::ClientToServer, &mut server)
                    .await
                    .unwrap();
                let out = Keys::default_keys()
                    .encode(
                        Direction::ServerToClient,
                        &Frame {
                            flags: KIND_REPLY,
                            typ: RQ_MAIN,
                            payload: vec![0; n],
                        },
                    )
                    .unwrap();
                tokio::io::AsyncWriteExt::write_all(&mut server, &out)
                    .await
                    .unwrap();
                server
            });
            let r = c.main().await.unwrap();
            assert_eq!(r.more, n > 65020, "n={n}");
            assert_eq!(r.payload.len(), n);
            drop(srv.await.unwrap());
        }
    }

    #[tokio::test]
    async fn logout_sends_without_waiting() {
        let (client, mut server) = duplex(4096);
        let c = Conn::for_test(client, Duration::from_secs(1));
        let srv = tokio::spawn(async move {
            Keys::default_keys()
                .decode(Direction::ClientToServer, &mut server)
                .await
                .unwrap()
        });
        c.logout().await.unwrap();
        let f = srv.await.unwrap();
        assert_eq!(f.typ, RQ_LOGOUT);
        assert_eq!(f.kind(), KIND_REQUEST);
        assert!(f.payload.is_empty());
    }

    /// RQ_SUBSCRIBE payloads the DLL sent on the demo server: alltrades for LKOH, VTBR, GAZP,
    /// SBER on TQBR (board 37); the matching unsubscribe; and alltrades+quotations (mask 5) for
    /// SBER on TQBR.
    #[test]
    fn subscribe_payload_matches_dll() {
        let tq = |mask: u8, ids: &[u16]| -> Vec<SubscribeItem> {
            ids.iter()
                .map(|&sec_id| SubscribeItem {
                    sec_id,
                    board: 37,
                    mask,
                })
                .collect()
        };
        let cases = [
            (
                tq(SUB_ALL_TRADES, &[4, 889, 379, 26]),
                "00040025040379002504017b002504001a002504",
            ),
            (
                tq(0, &[4, 889, 379, 26]),
                "00040025000379002500017b002500001a002500",
            ),
            (tq(SUB_ALL_TRADES | SUB_QUOTATIONS, &[26]), "001a002505"),
        ];
        for (items, want) in cases {
            assert_eq!(hex::encode(subscribe_payload(&items)), want);
        }
    }
}
