//! Port of `native/session/changepwd.go`: RQ_CHANGE_PWD (type 3, changepass.md D+O).

use sha1::{Digest, Sha1};
use tokio::io::{AsyncRead, AsyncWrite};

use super::login::Conn;
use crate::records::cp1251;
use crate::wire::{self, Reader};
use crate::{Error, Result};

/// RQ_CHANGE_PWD.
pub(crate) const RQ_CHANGE_PWD: u8 = 3;

/// The type-3 reply: B status (0 ok, 1 wrong old, 2 text), and the C-string message for
/// status 2 (CP1251 on the wire, decoded here; Go keeps the raw bytes and decodes at the
/// connector).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChangePasswordReply {
    pub(crate) status: u8,
    pub(crate) message: String,
}

/// The O 56-byte RQ_CHANGE_PWD body: SHA-1(oldpass)[20] + 8 zero bytes + SHA-1(newpass)[20] +
/// 8 zero bytes.
///
/// SECURITY: the DLL sends UNSALTED SHA-1 of the password (no random, no salt). This is
/// required for DLL compatibility and is an explicit I-risk, matching
/// docs/protocol/changepass.md.
pub(crate) fn change_password_payload(old_password: &str, new_password: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(56);
    out.extend_from_slice(&Sha1::digest(old_password.as_bytes()));
    out.extend_from_slice(&[0; 8]);
    out.extend_from_slice(&Sha1::digest(new_password.as_bytes()));
    out.extend_from_slice(&[0; 8]);
    out
}

/// Decodes the type-3 reply payload strictly:
///   - status 0/1: exactly one byte;
///   - status 2: a non-empty NUL-terminated C-string message, no trailing bytes;
///   - zero-length, other statuses or extra bytes: [`Error::ChangePasswordFatal`].
pub(crate) fn parse_change_password_reply(payload: &[u8]) -> Result<ChangePasswordReply> {
    let Some((&status, rest)) = payload.split_first() else {
        return Err(Error::ChangePasswordFatal);
    };
    match status {
        0 | 1 => {
            if !rest.is_empty() {
                return Err(Error::ChangePasswordFatal);
            }
            Ok(ChangePasswordReply {
                status,
                message: String::new(),
            })
        }
        2 => {
            if payload.len() < 3 {
                return Err(Error::ChangePasswordFatal);
            }
            let mut r = Reader::new(rest);
            match read_c_string_limit(&mut r, 0xfff0) {
                Ok(m) if !m.is_empty() && r.len() == 0 => Ok(ChangePasswordReply {
                    status,
                    message: cp1251(&m),
                }),
                _ => Err(Error::ChangePasswordFatal),
            }
        }
        _ => Err(Error::ChangePasswordFatal),
    }
}

/// Reads a NUL-terminated string of at most `max` characters (the reply text is a C-string,
/// changepass.md D); returns the raw bytes.
pub(crate) fn read_c_string_limit(r: &mut Reader<'_>, max: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(32);
    for i in 0..=max {
        let b = r.byte().map_err(|e| Error::from(e).context("C-string"))?;
        if b == 0 {
            return Ok(out);
        }
        if i == max {
            break;
        }
        out.push(b);
    }
    Err(Error::Protocol(format!("C-string longer than {max} bytes")))
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Conn<S> {
    /// Sends RQ_CHANGE_PWD and parses the reply. An empty or malformed reply is fatal: the DLL
    /// closes the connection and reports connected="false"; here [`Error::ChangePasswordFatal`]
    /// is returned and the caller closes the connection. Session keys are not changed (D: the
    /// DLL keeps the old keys until the next login).
    pub(crate) async fn change_password(
        &mut self,
        old_password: &str,
        new_password: &str,
    ) -> Result<ChangePasswordReply> {
        let reply = self
            .request(
                RQ_CHANGE_PWD,
                &change_password_payload(old_password, new_password),
            )
            .await?;
        // Any malformed reply is the DLL fatal "incorrect server buffer" path.
        parse_change_password_reply(&reply)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{DuplexStream, duplex};

    use super::super::testsupport::*;
    use super::*;
    use crate::session::login::Conn;
    use crate::testutil::fixture;
    use crate::wire::{KIND_REPLY, Keys};

    /// Pins the 56-byte payload of the O fixture (unsalted SHA-1 of "OldPass2!"/"TestPass1!"
    /// plus reserved zeros).
    #[test]
    fn change_password_payload_matches_dll() {
        let got = change_password_payload("OldPass2!", "TestPass1!");
        assert_eq!(got, fixture("session/testdata/changepwd-request.hex"));
        assert_eq!(got.len(), 56);
    }

    /// Parses the three O reply fixtures.
    #[test]
    fn change_password_replies() {
        for (name, status, message) in [
            ("changepwd-reply-ok.hex", 0, ""),
            ("changepwd-reply-wrong-old.hex", 1, ""),
            ("changepwd-reply-error.hex", 2, "Server says: bad password"),
        ] {
            let reply =
                parse_change_password_reply(&fixture(&format!("session/testdata/{name}"))).unwrap();
            assert_eq!(
                (reply.status, reply.message.as_str()),
                (status, message),
                "{name}"
            );
        }
    }

    /// An empty reply is the fatal DLL path and closes the session connection (session keys
    /// stay unchanged, D).
    #[test]
    fn change_password_empty_reply_fatal() {
        assert!(matches!(
            parse_change_password_reply(&[]),
            Err(Error::ChangePasswordFatal)
        ));
    }

    /// Only 0/1 single-byte and 2 + non-empty C-string are valid; everything else is the fatal
    /// DLL path.
    #[test]
    fn change_password_strict_reply() {
        for p in [&[0u8][..], &[1], &[2, b'h', b'i', 0]] {
            parse_change_password_reply(p).unwrap_or_else(|e| panic!("valid {p:x?}: {e}"));
        }
        let invalid: [&[u8]; 9] = [
            &[],
            &[2],
            &[2, 0],
            &[2, b'h', b'i'],
            &[2, b'h', b'i', 0, 0],
            &[0, 0],
            &[1, 0],
            &[3],
            &[0xff],
        ];
        for p in invalid {
            assert!(
                matches!(
                    parse_change_password_reply(p),
                    Err(Error::ChangePasswordFatal)
                ),
                "invalid {p:x?}"
            );
        }
    }

    #[test]
    fn c_string_limit() {
        let mut r = Reader::new(b"abc\0rest");
        assert_eq!(read_c_string_limit(&mut r, 3).unwrap(), b"abc");
        let mut r = Reader::new(b"abcd\0");
        assert_eq!(
            read_c_string_limit(&mut r, 3).unwrap_err().to_string(),
            "C-string longer than 3 bytes"
        );
        let mut r = Reader::new(b"abc");
        assert_eq!(
            read_c_string_limit(&mut r, 9).unwrap_err().to_string(),
            "C-string: wire: short buffer"
        );
    }

    async fn serve_one(mut server: DuplexStream, reply: Vec<u8>) -> Vec<u8> {
        let keys = Keys::default_keys();
        let f = read_client_frame(&keys, &mut server).await;
        write_server_frame(&keys, &mut server, KIND_REPLY, f.typ, &reply).await;
        f.payload
    }

    /// The request goes out as RQ_CHANGE_PWD and the reply is parsed; a malformed reply is
    /// the fatal error.
    #[tokio::test]
    async fn change_password_round_trip() {
        let (client, server) = duplex(1 << 16);
        let mut c = Conn::for_test(client, Duration::from_secs(5));
        let srv = tokio::spawn(serve_one(server, vec![1]));
        let reply = c.change_password("OldPass2!", "TestPass1!").await.unwrap();
        assert_eq!(reply.status, 1);
        assert_eq!(
            srv.await.unwrap(),
            change_password_payload("OldPass2!", "TestPass1!")
        );

        let (client, server) = duplex(1 << 16);
        let mut c = Conn::for_test(client, Duration::from_secs(5));
        tokio::spawn(serve_one(server, vec![]));
        assert!(matches!(
            c.change_password("a", "b").await,
            Err(Error::ChangePasswordFatal)
        ));
    }
}
