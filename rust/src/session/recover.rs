//! Port of `native/session/recover.go`: the DLL short recovery path (RQ_RELOGIN + RQ_RECOVER).
//! See docs/protocol/connect.md.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use super::login::{Conn, RQ_RECOVER, RQ_RELOGIN, write_all};
use crate::wire::{self, Direction, Frame, Keys, Reader, Writer};
use crate::{Error, Result};

const MAX_LOGIN: usize = 12;

/// RQ_RELOGIN: Z12: the login up to 12 bytes plus NUL. The request is sent on the default
/// keys (RE-1).
pub(crate) fn relogin_payload(login: &str) -> Vec<u8> {
    let mut w = Writer::new();
    w.string(login, MAX_LOGIN);
    w.into_bytes()
}

/// RQ_RECOVER: Bn: the session token from the RQ_RELOGIN reply (exactly its bytes, no length
/// prefix) followed by L: last_seq, the send counter of the last ordinary request. The request
/// is sent on the saved session keys (RE-1).
pub(crate) fn recover_payload(token: &[u8], last_seq: i32) -> Vec<u8> {
    let mut w = Writer::new();
    w.raw(token);
    w.int32(last_seq);
    w.into_bytes()
}

/// The RQ_RELOGIN response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReloginReply {
    pub(crate) token: Vec<u8>,
    pub(crate) sid: u8,
}

/// Decodes the RQ_RELOGIN response: B:len, Bn:token, B:sid.
pub(crate) fn parse_relogin_reply(p: &[u8]) -> Result<ReloginReply> {
    let mut r = Reader::new(p);
    let n = r
        .byte()
        .map_err(|e| Error::from(e).context("RQ_RELOGIN reply"))?;
    let token = r
        .raw(usize::from(n))
        .map_err(|e| Error::from(e).context("RQ_RELOGIN token"))?
        .to_vec();
    let sid = r
        .byte()
        .map_err(|e| Error::from(e).context("RQ_RELOGIN sid"))?;
    Ok(ReloginReply { token, sid })
}

/// A sentinel with the Go `fmt.Errorf("%w: ...", sentinel)` detail.
fn detailed(base: Error, detail: String) -> Error {
    Error::Detail {
        base: Box::new(base),
        detail,
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Conn<S> {
    /// Reconnects the session on `stream`, the DLL short recovery path: RQ_RELOGIN is sent on
    /// the default keys (63), the token and SID are parsed and another server is refused
    /// ([`Error::NotSameServer`]), then RQ_RECOVER is sent on the saved session keys (64) with
    /// the send counter and the reply frame is checked. On success the stream is replaced (the
    /// old one is shut down); the keys, the catalog and the subscriptions stay valid because
    /// the server keeps the session state (docs/protocol/connect.md). On failure the
    /// connection is left as it was and `stream` is dropped.
    ///
    /// The whole exchange is bounded by the request timeout.
    #[cfg(test)]
    pub(crate) async fn restore(&mut self, stream: S, login: &str) -> Result<()> {
        let limit = self.timeout;
        self.restore_within(stream, login, limit).await
    }

    /// [`Conn::restore`] bounded by `limit` as well as the request timeout, whichever is
    /// shorter (Go: the deadline of the attempt context, min(remaining window, 10 s)).
    pub(crate) async fn restore_within(
        &mut self,
        mut stream: S,
        login: &str,
        limit: Duration,
    ) -> Result<()> {
        if self.detached {
            return Err(Error::NotConnected);
        }
        let timeout = self.timeout.min(limit);
        let sid = self.sid;
        let seq = self.last_seq();
        let last_type = self.last_type();
        let saved = &self.keys;
        let run = async {
            let default = Keys::default_keys();
            send(&default, &mut stream, RQ_RELOGIN, relogin_payload(login)).await?;
            let f = default
                .decode(Direction::ServerToClient, &mut stream)
                .await?;
            if f.kind() == wire::KIND_BYE {
                return Err(Error::Bye {
                    reason: String::new(),
                });
            }
            if f.kind() != wire::KIND_REPLY || f.typ != RQ_RELOGIN {
                return Err(detailed(
                    Error::IncorrectRelogin,
                    format!("flags {:#x} type {:#x}", f.flags, f.typ),
                ));
            }
            let reply = parse_relogin_reply(&f.payload)
                .map_err(|e| detailed(Error::IncorrectRelogin, e.to_string()))?;
            if reply.sid != sid {
                // The DLL compares the SID unconditionally (including a recorded SID of 0) and
                // aborts the recovery with -0xe on a mismatch.
                return Err(detailed(
                    Error::NotSameServer,
                    format!("SID {} instead of {}", reply.sid, sid),
                ));
            }

            send(
                saved,
                &mut stream,
                RQ_RECOVER,
                recover_payload(&reply.token, seq),
            )
            .await?;
            let f = saved.decode(Direction::ServerToClient, &mut stream).await?;
            if f.kind() != wire::KIND_REPLY || (f.typ != RQ_RECOVER && f.typ != last_type) {
                return Err(detailed(
                    Error::IncorrectRecover,
                    format!("flags {:#x} type {:#x}", f.flags, f.typ),
                ));
            }
            Ok(())
        };
        match tokio::time::timeout(timeout, run).await {
            Ok(r) => r?,
            Err(_) => return Err(Error::Timeout),
        }
        let mut old = std::mem::replace(&mut self.stream, stream);
        self.abandoned.clear(); // replies of the old socket never come
        self.broken = false; // the new stream starts at a frame boundary
        let _ = old.shutdown().await;
        Ok(())
    }
}

async fn send<S: AsyncWrite + Unpin>(
    keys: &Keys,
    stream: &mut S,
    typ: u8,
    payload: Vec<u8>,
) -> Result<()> {
    let out = keys.encode(
        Direction::ClientToServer,
        &Frame {
            flags: wire::KIND_REQUEST,
            typ,
            payload,
        },
    )?;
    write_all(stream, &out).await
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, DuplexStream, duplex};

    use super::super::testsupport::*;
    use super::*;
    use crate::session::login::Conn;
    use crate::testutil::fixture_text;
    use crate::wire::{KIND_BYE, KIND_REPLY, KIND_REQUEST, Keys, Reader};

    fn session_keys() -> Keys {
        Keys::new(&[0x40; 32], [0x70; 8]).unwrap()
    }

    /// A connection that went through login: session keys, SID 7, one ordinary request sent.
    fn logged_in(stream: DuplexStream) -> Conn<DuplexStream> {
        let mut c = Conn::for_test(stream, Duration::from_secs(5));
        c.keys = session_keys();
        c.sid = 7;
        c.seq = 61;
        c.last_type = 5;
        c
    }

    /// The RQ_RELOGIN payload is Z12: the login up to 12 bytes plus NUL, sent on the default
    /// keys (RE-1, docs/protocol/connect.md).
    #[test]
    fn relogin_payload_test() {
        assert_eq!(
            hex::encode(relogin_payload("TESTLOGIN")),
            "544553544c4f47494e00"
        );
        assert_eq!(
            hex::encode(relogin_payload("AAAAAAAAAAAAAAA")),
            "41414141414141414141414100"
        );
    }

    /// The RQ_RECOVER payload is the session token from the RQ_RELOGIN reply (no length
    /// prefix) followed by packed L: lastSeq, sent on the session keys.
    #[test]
    fn recover_payload_test() {
        assert_eq!(
            hex::encode(recover_payload(&[0xde, 0xad, 0xbe, 0xef], 42)),
            "deadbeefa102"
        );
        assert_eq!(hex::encode(recover_payload(&[], 0)), "00");
    }

    /// The RQ_RELOGIN reply is B:len, Bn:token, B:sid.
    #[test]
    fn parse_relogin_reply_test() {
        let token = [0xde, 0xad, 0xbe, 0xef];
        let mut reply = vec![token.len() as u8];
        reply.extend_from_slice(&token);
        reply.push(7);
        let got = parse_relogin_reply(&reply).unwrap();
        assert_eq!((got.token.as_slice(), got.sid), (&token[..], 7));
        let err = parse_relogin_reply(&[4, 1, 2]).unwrap_err();
        assert_eq!(err.to_string(), "RQ_RELOGIN token: wire: short buffer");
        assert!(!err.is_transport());
        assert_eq!(
            parse_relogin_reply(&[]).unwrap_err().to_string(),
            "RQ_RELOGIN reply: wire: short buffer"
        );
        assert_eq!(
            parse_relogin_reply(&[0]).unwrap_err().to_string(),
            "RQ_RELOGIN sid: wire: short buffer"
        );
    }

    /// Compares the builders and the parser with the RE-2 E05 capture of a short reconnect
    /// (Wine + DLL against the demo server): RQ_RELOGIN carried TESTLOGIN+NUL, the reply carried
    /// the token and SID 0, and RQ_RECOVER carried that token plus lastSeq=61.
    #[test]
    fn recover_payload_matches_dll() {
        let data = fixture_text("session/testdata/recover-short-live.hex");
        let (mut relogin, mut relogin_reply, mut recover) = (None, None, None);
        for (n, line) in data.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split_whitespace().collect();
            assert!(fields.len() >= 2, "line {}: {line:?}", n + 1);
            let typ: u8 = fields[1].parse().unwrap();
            let payload = fields
                .get(2)
                .map(|h| hex::decode(h).unwrap())
                .unwrap_or_default();
            match (fields[0], typ) {
                ("C>S", RQ_RELOGIN) => relogin = Some(payload),
                ("S>C", RQ_RELOGIN) => relogin_reply = Some(payload),
                ("C>S", RQ_RECOVER) => recover = Some(payload),
                _ => {}
            }
        }
        let (relogin, relogin_reply, recover) =
            (relogin.unwrap(), relogin_reply.unwrap(), recover.unwrap());
        assert_eq!(relogin_payload("TESTLOGIN"), relogin);
        let reply = parse_relogin_reply(&relogin_reply).unwrap();
        assert_eq!(reply.sid, 0);
        assert_eq!(recover_payload(&reply.token, 61), recover);
        // The lastSeq really is the packed tail after the token.
        let mut r = Reader::new(&recover[reply.token.len()..]);
        assert_eq!(r.int32().unwrap(), 61);
        // The DLL emitted recover="true" right after connected="..." (the same shape the
        // connector renders).
        let callbacks = fixture_text("session/testdata/recover-short-live.xml");
        assert!(callbacks.contains(r#"connected="true" recover="true""#));
    }

    /// Scripted server of one reconnect: RQ_RELOGIN on the default keys answered with `token`
    /// and `sid`, RQ_RECOVER on the session keys answered with the type of the last request.
    fn serve_restore(
        mut server: DuplexStream,
        token: Vec<u8>,
        sid: u8,
    ) -> tokio::task::JoinHandle<(Vec<u8>, Vec<u8>, DuplexStream)> {
        tokio::spawn(async move {
            let default = Keys::default_keys();
            let f = read_client_frame(&default, &mut server).await;
            assert_eq!((f.typ, f.kind()), (RQ_RELOGIN, KIND_REQUEST));
            let relogin = f.payload;
            let mut reply = vec![token.len() as u8];
            reply.extend_from_slice(&token);
            reply.push(sid);
            write_server_frame(&default, &mut server, KIND_REPLY, RQ_RELOGIN, &reply).await;
            let f = read_client_frame(&session_keys(), &mut server).await;
            assert_eq!((f.typ, f.kind()), (RQ_RECOVER, KIND_REQUEST));
            write_server_frame(&session_keys(), &mut server, KIND_REPLY, RQ_RECOVER, &[]).await;
            (relogin, f.payload, server)
        })
    }

    /// The short recovery path end to end: the frames, the SID check, the swap of the stream
    /// and the clean-up of the abandoned list.
    #[tokio::test]
    async fn restore_replaces_the_stream() {
        let (old_client, mut old_server) = duplex(1 << 16);
        let mut c = logged_in(old_client);
        c.abandoned.push(148);
        let (new_client, new_server) = duplex(1 << 16);
        let srv = serve_restore(new_server, vec![0xde, 0xad], 7);
        c.restore(new_client, "TESTLOGIN").await.unwrap();
        let (relogin, recover, mut new_server) = srv.await.unwrap();
        assert_eq!(hex::encode(relogin), "544553544c4f47494e00");
        assert_eq!(recover, recover_payload(&[0xde, 0xad], 61));
        assert!(c.abandoned.is_empty());
        // The old connection is closed by the swap.
        let mut buf = Vec::new();
        assert_eq!(old_server.read_to_end(&mut buf).await.unwrap(), 0);
        // The restored connection keeps the session keys and the counter, and works.
        let echo = tokio::spawn(async move {
            let f = read_client_frame(&session_keys(), &mut new_server).await;
            write_server_frame(&session_keys(), &mut new_server, KIND_REPLY, f.typ, &[9]).await;
            f.typ
        });
        assert_eq!(c.request(50, &[]).await.unwrap(), [9]);
        assert_eq!(echo.await.unwrap(), 50);
        assert_eq!((c.last_seq(), c.sid()), (62, 7));
    }

    /// The reply to RQ_RECOVER may carry the type of the interrupted request instead of 64.
    #[tokio::test]
    async fn restore_accepts_the_last_request_type() {
        let mut c = logged_in(duplex(64).0);
        let (new_client, mut server) = duplex(1 << 16);
        let srv = tokio::spawn(async move {
            let default = Keys::default_keys();
            read_client_frame(&default, &mut server).await;
            write_server_frame(&default, &mut server, KIND_REPLY, RQ_RELOGIN, &[0, 7]).await;
            read_client_frame(&session_keys(), &mut server).await;
            write_server_frame(&session_keys(), &mut server, KIND_REPLY, 5, &[]).await;
        });
        c.restore(new_client, "TESTLOGIN").await.unwrap();
        srv.await.unwrap();
    }

    /// Another SID is refused with the NotSameServer sentinel plus detail; the connection is
    /// left untouched.
    #[tokio::test]
    async fn restore_refuses_another_server() {
        let (old_client, mut old_server) = duplex(1 << 16);
        let mut c = logged_in(old_client);
        let (new_client, new_server) = duplex(1 << 16);
        let mut new_server = new_server;
        let srv = tokio::spawn(async move {
            let default = Keys::default_keys();
            read_client_frame(&default, &mut new_server).await;
            write_server_frame(
                &default,
                &mut new_server,
                KIND_REPLY,
                RQ_RELOGIN,
                &[1, 0xaa, 9],
            )
            .await;
        });
        let err = c.restore(new_client, "TESTLOGIN").await.unwrap_err();
        srv.await.unwrap();
        assert!(matches!(err.root(), Error::NotSameServer), "{err}");
        assert_eq!(
            err.to_string(),
            "transaq: reconnect to a different server: SID 9 instead of 7"
        );
        // Not a transport error: the recovery loop keeps retrying until the TTL.
        assert!(!err.is_transport());
        // The old stream still works.
        let keys = session_keys();
        let echo = tokio::spawn(async move {
            let f = read_client_frame(&keys, &mut old_server).await;
            write_server_frame(&keys, &mut old_server, KIND_REPLY, f.typ, &[1]).await;
        });
        assert_eq!(c.request(50, &[]).await.unwrap(), [1]);
        echo.await.unwrap();
    }

    #[tokio::test]
    async fn restore_rejects_bad_relogin_reply() {
        // Wrong type, BYE, and an unparsable reply.
        let cases: [(u8, u8, Vec<u8>); 3] = [
            (KIND_REPLY, 50, vec![0, 7]),
            (KIND_BYE, RQ_RELOGIN, vec![]),
            (KIND_REPLY, RQ_RELOGIN, vec![5, 1]),
        ];
        let wants = [
            "transaq: incorrect server RELOGIN response: flags 0x2 type 0x32",
            "transaq: connection closed by server (BYE)",
            "transaq: incorrect server RELOGIN response: RQ_RELOGIN token: wire: short buffer",
        ];
        for ((flags, typ, payload), want) in cases.into_iter().zip(wants) {
            let mut c = logged_in(duplex(64).0);
            let (new_client, mut server) = duplex(1 << 16);
            tokio::spawn(async move {
                let default = Keys::default_keys();
                read_client_frame(&default, &mut server).await;
                write_server_frame(&default, &mut server, flags, typ, &payload).await;
                server
            });
            let err = c.restore(new_client, "TESTLOGIN").await.unwrap_err();
            assert_eq!(err.to_string(), want);
            assert_eq!(
                matches!(err.root(), Error::IncorrectRelogin),
                want.contains("RELOGIN")
            );
        }
    }

    #[tokio::test]
    async fn restore_rejects_bad_recover_reply() {
        let mut c = logged_in(duplex(64).0);
        let (new_client, mut server) = duplex(1 << 16);
        tokio::spawn(async move {
            let default = Keys::default_keys();
            read_client_frame(&default, &mut server).await;
            write_server_frame(&default, &mut server, KIND_REPLY, RQ_RELOGIN, &[0, 7]).await;
            read_client_frame(&session_keys(), &mut server).await;
            // Neither 64 nor the last request type (5).
            write_server_frame(&session_keys(), &mut server, KIND_REPLY, 50, &[]).await;
            server
        });
        let err = c.restore(new_client, "TESTLOGIN").await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "transaq: incorrect server RECOVER response: flags 0x2 type 0x32"
        );
        assert!(matches!(err.root(), Error::IncorrectRecover));
        assert!(!err.is_transport());
    }

    /// A silent server: the restore gives up after the request timeout; a stream that closes
    /// is a transport error.
    #[tokio::test]
    async fn restore_timeout_and_eof_are_transport() {
        let mut c = logged_in(duplex(64).0);
        c.set_request_timeout(Duration::from_millis(30));
        let (new_client, _server) = duplex(1 << 16);
        let err = c.restore(new_client, "TESTLOGIN").await.unwrap_err();
        assert!(matches!(err, Error::Timeout) && err.is_transport(), "{err}");
        let (new_client, server) = duplex(1 << 16);
        drop(server);
        let err = c.restore(new_client, "TESTLOGIN").await.unwrap_err();
        assert!(err.is_transport(), "{err}");
    }

    /// Port of `TestRestoreCloseRace`. In Go `Close` and `Restore` run on different goroutines
    /// and the race was Close reading the socket while Restore swapped it. In Rust both take the
    /// connection by `&mut self`/`self`, so the compiler rules that interleaving out (a data
    /// race cannot be written). What stays meaningful is the sequential property: after any
    /// number of restores the connection is the last stream, every replaced stream was closed,
    /// and `close` then shuts the current one.
    #[tokio::test]
    async fn restore_close_race() {
        let (first, first_server) = duplex(1 << 16);
        let mut c = logged_in(first);
        drop(first_server); // the first server dropped the connection
        let mut previous: Option<DuplexStream> = None;
        for i in 0..100 {
            let (client, server) = duplex(1 << 16);
            let srv = serve_restore(server, vec![i as u8], 7);
            c.restore(client, "TESTLOGIN").await.unwrap();
            let (_, _, server) = srv.await.unwrap();
            if let Some(mut old) = previous.replace(server) {
                // The stream replaced by this restore is closed.
                let mut buf = Vec::new();
                assert_eq!(old.read_to_end(&mut buf).await.unwrap(), 0, "restore {i}");
            }
        }
        let mut last = previous.unwrap();
        c.close().await.unwrap();
        let mut buf = Vec::new();
        assert_eq!(last.read_to_end(&mut buf).await.unwrap(), 0);
    }
}
