//! Port of `login_test.go` and `abandoned_test.go`. The server side runs over
//! `tokio::io::duplex`, scripted with the replies recorded in the Go tests.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::sync::oneshot;

use super::*;
use crate::wire::{KIND_BYE, KIND_REPLY, KIND_REQUEST};

/// The test password of the Go tests (`testserver.Password`).
const TEST_PASSWORD: &str = "TESTPASS";

fn unhex(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap()
}

// Exchange recorded with the DLL against a local stub. The server bytes are those the DLL
// accepted; with them it logged "SID# 7 UID# 4242" and moved to the LOADING state. The stub
// issued session key 40..5f and sync 70..77.
const DLL_LOGIN_REQUEST: &str = "e920e526b0d5603b9021ab352b9268fca36d964c861698e8f82e56";
const STUB_LOGIN_REPLY: &str = "d7c6c64985ed4716d5cfc74138835a3ee034";
const STUB_PWD_REPLY: &str = "d7e9c612a09a7307d5f98ddfc1df238d566b3ff5080d5f55670c23c7d7de9710\
f4d9ab2fdbab9822915b38db0d1f444e1a69a6c3226093aa73d7658dad201e26\
8547ea33eeac5f82e32a10596fbbae695562c9f7a972a1119c";
// Header of the first post-login request (RQ_TIME, empty payload) as the DLL sent it under the
// session key.
const DLL_TIME_REQUEST: &str = "7a451ae0505f09e4";

fn cfg() -> Config {
    Config {
        login: "TESTLOGIN".into(),
        password: TEST_PASSWORD.into(),
        ..Default::default()
    }
}

fn server_frame(keys: &Keys, flags: u8, typ: u8, payload: &[u8]) -> Vec<u8> {
    keys.encode(
        Direction::ServerToClient,
        &Frame {
            flags,
            typ,
            payload: payload.to_vec(),
        },
    )
    .unwrap()
}

async fn read_client_frame(keys: &Keys, s: &mut DuplexStream) -> Frame {
    keys.decode(Direction::ClientToServer, s).await.unwrap()
}

#[test]
fn login_payload_matches_dll() {
    assert_eq!(
        hex::encode(login_payload("TESTLOGIN")),
        "78004e0001021c544553544c4f47494e00ffe8"
    );
}

/// RQ_PWD body traced by the DLL with host strings replaced by values of the same length;
/// proof, addresses and trailer are unchanged.
#[test]
fn pwd_payload_layout() {
    let c = Cipher::new(&password_key("TESTPASS")).unwrap();
    let ci = ClientInfo {
        computer_name: "TESTHOST-MAC-01".into(),
        user_name: "testuser".into(),
        os: "Windows 10  (Bld 19045) ".into(),
        addresses: vec![16782022, -2130466624],
        ..Default::default()
    };
    let got = pwd_payload(&c, &[1, 2, 3, 4, 5, 6, 7, 8], &ci).unwrap();
    // Proof, strings, packed hardware id 0, the two addresses, the terminating 0, the trailer.
    let want = format!(
        "211cf3ef536a73bf{}00632c01100c74c5ef070000",
        hex::encode(b"TESTHOST-MAC-01\0testuser\0Windows 10  (Bld 19045) \0")
    );
    assert_eq!(hex::encode(&got), want);
}

#[tokio::test]
async fn login_against_recorded_server() {
    let (client, mut server) = duplex(1 << 16);
    let srv = tokio::spawn(async move {
        let want = unhex(DLL_LOGIN_REQUEST);
        let mut got = vec![0u8; want.len()];
        server.read_exact(&mut got).await.unwrap();
        assert_eq!(got, want, "unexpected client bytes");
        server.write_all(&unhex(STUB_LOGIN_REPLY)).await.unwrap();
        let f = read_client_frame(&Keys::default_keys(), &mut server).await;
        assert_eq!(f.typ, RQ_PWD);
        assert!(f.payload.starts_with(&unhex("211cf3ef536a73bf")));
        server.write_all(&unhex(STUB_PWD_REPLY)).await.unwrap();
        let want = unhex(DLL_TIME_REQUEST);
        let mut got = vec![0u8; want.len()];
        server.read_exact(&mut got).await.unwrap();
        assert_eq!(got, want, "unexpected RQ_TIME bytes");
    });

    let (mut conn, info) = Conn::login(client, &cfg()).await.unwrap();
    assert_eq!(info.uid, 4242);
    assert_eq!(info.sid, 7);
    assert_eq!(info.session_timeout, 120);
    assert_eq!(info.text1, "SRVNAME");
    assert_eq!(conn.sid(), 7);
    // The server closed after reading the request: a clean EOF at a frame boundary.
    let err = conn.request(RQ_TIME, &[]).await.unwrap_err();
    assert!(matches!(err, Error::Eof), "RQ_TIME: {err}");
    assert!(err.is_transport());
    srv.await.unwrap();
}

#[test]
fn login_error_with_message() {
    let c = Cipher::new(&password_key("x")).unwrap();
    let mut p = vec![PWD_STATUS_MESSAGE];
    p.extend_from_slice(b"bad password\0");
    let err = parse_pwd_reply(&c, &p).unwrap_err();
    match &err {
        Error::Login { code, text } => {
            assert_eq!(*code, 0x0e);
            assert_eq!(text, "bad password");
        }
        e => panic!("err = {e}"),
    }
    assert_eq!(
        err.to_string(),
        "transaq login failed: code 14: bad password"
    );
}

/// The server answers RQ_PWD with BYE and a one-byte reason when it refuses the login after the
/// password check (S, production 2026-11-05: payload 04 while another session of the same login
/// was open). The DLL turns the byte into a text of its login error table (FUN_1801043f0).
#[tokio::test]
async fn login_bye_carries_reason() {
    let (client, mut server) = duplex(1 << 16);
    tokio::spawn(async move {
        let keys = Keys::default_keys();
        read_client_frame(&keys, &mut server).await;
        server.write_all(&unhex(STUB_LOGIN_REPLY)).await.unwrap();
        read_client_frame(&keys, &mut server).await;
        let bye = server_frame(&keys, KIND_BYE, RQ_PWD, &[4]);
        server.write_all(&bye).await.unwrap();
    });
    let err = Conn::login(client, &cfg()).await.err().unwrap();
    match &err {
        Error::Login { code: 4, text } => assert_eq!(
            text,
            "Пользователь с таким идентификатором уже подключен к серверу"
        ),
        e => panic!("err = {e}, want Login code 4"),
    }
    assert_eq!(
        login_error_text(4),
        Some("Пользователь с таким идентификатором уже подключен к серверу")
    );
}

#[test]
fn login_error_text_table() {
    let cases = [
        (1, Some("Ошибка подключения")),
        (2, Some("Неверный идентификатор, пароль или Touch Memory")),
        (5, Some("Unpermitted IP address")),
        (
            13,
            Some("Данный тип криптопровайдера не поддерживается сервером"),
        ),
        (14, None),
        (0, None),
    ];
    for (code, want) in cases {
        assert_eq!(login_error_text(code), want, "login_error_text({code})");
    }
}

#[test]
fn config_debug_hides_password() {
    let dbg = format!("{:?}", cfg());
    assert!(!dbg.contains(TEST_PASSWORD), "{dbg}");
    assert!(dbg.contains("TESTLOGIN"));
}

#[test]
fn error_display_matches_go() {
    let e = Error::Login {
        code: 7,
        text: String::new(),
    };
    assert_eq!(e.to_string(), "transaq login failed: code 7");
    assert_eq!(
        Error::Bye {
            reason: String::new()
        }
        .to_string(),
        "transaq: connection closed by server (BYE)"
    );
    assert_eq!(
        Error::Bye {
            reason: "04".into()
        }
        .to_string(),
        "transaq: connection closed by server (BYE): reason 04"
    );
    assert_eq!(
        Error::Transaction {
            code: 3,
            message: "m".into()
        }
        .to_string(),
        "transaq: transaction rejected (RSM code 3): m"
    );
    assert_eq!(
        Error::OutcomeUnknown {
            local_id: crate::model::LocalTransactionId(5),
            cause: Box::new(Error::Timeout),
        }
        .to_string(),
        "transaq: transaction 5 outcome is unknown: i/o timeout"
    );
    assert_eq!(
        Error::RecoveryTimeout {
            ttl: Duration::from_secs(120),
            last: Box::new(Error::Bye {
                reason: String::new()
            }),
        }
        .to_string(),
        "transaq: connection lost and not recovered within 2m0s: \
         transaq: connection closed by server (BYE)"
    );
    assert_eq!(Error::ShortBuffer.to_string(), "wire: short buffer");
}

/// Transport classification of Go's `isTransportError` survives the wire mapping.
#[test]
fn transport_classification() {
    use crate::wire::Error as W;
    let eof: Error = W::Eof.into();
    let partial: Error = W::Truncated.into();
    let short: Error = W::ShortBuffer.into();
    let crc: Error = W::HeaderCrc.into();
    let io: Error = W::Io(std::io::Error::from(std::io::ErrorKind::BrokenPipe)).into();
    assert!(matches!(eof, Error::Eof) && eof.is_transport());
    assert!(matches!(partial, Error::UnexpectedEof) && partial.is_transport());
    assert!(io.is_transport());
    assert!(
        Error::Bye {
            reason: String::new()
        }
        .is_transport()
    );
    assert!(Error::Timeout.is_transport());
    // A short payload buffer is a protocol error in Go (wire.ErrShortBuffer), not transport.
    assert!(matches!(short, Error::ShortBuffer) && !short.is_transport());
    assert!(!crc.is_transport());
    assert!(!Error::Protocol("x".into()).is_transport());
    assert!(!Error::IncorrectRelogin.is_transport());
}

// A request that timed out after it was written still gets its reply from the server. The next
// exchange must skip that stale reply instead of taking it for its own (oracle 2026-11-05:
// gethistorydata returned, its wait was given up, and the next RQ_MAIN failed with "incorrect
// server response: type 0x94").
#[tokio::test]
async fn abandoned_reply_is_skipped() {
    let (client, mut server) = duplex(1 << 16);
    let mut c = Conn::for_test(client, Duration::from_millis(50));
    let (release, released) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let keys = Keys::default_keys();
        let first = read_client_frame(&keys, &mut server).await;
        // Answer only after the client gave up waiting.
        released.await.unwrap();
        let out = server_frame(&keys, KIND_REPLY, first.typ, &[]);
        server.write_all(&out).await.unwrap();
        let second = read_client_frame(&keys, &mut server).await;
        let out = server_frame(&keys, KIND_REPLY, second.typ, &[0x42]);
        server.write_all(&out).await.unwrap();
    });

    let err = c.request(148, &[1]).await.unwrap_err();
    assert!(matches!(err, Error::Timeout), "timed-out request: {err}");
    release.send(()).unwrap();
    c.set_request_timeout(Duration::from_secs(5));
    let got = c.request(RQ_MAIN, &[]).await.unwrap();
    assert_eq!(got, [0x42]);
}

#[tokio::test]
async fn abandoned_reply_then_empty_timeout_keeps_connection_usable() {
    let (client, mut server) = duplex(1 << 16);
    let mut c = Conn::for_test(client, Duration::from_millis(50));
    let (release_first, released_first) = oneshot::channel::<()>();
    let (release_second, released_second) = oneshot::channel::<()>();
    let srv = tokio::spawn(async move {
        let keys = Keys::default_keys();
        let first = read_client_frame(&keys, &mut server).await;
        released_first.await.unwrap();
        server
            .write_all(&server_frame(&keys, KIND_REPLY, first.typ, &[]))
            .await
            .unwrap();
        let second = read_client_frame(&keys, &mut server).await;
        released_second.await.unwrap();
        server
            .write_all(&server_frame(&keys, KIND_REPLY, second.typ, &[]))
            .await
            .unwrap();
        let third = tokio::time::timeout(
            Duration::from_secs(1),
            read_client_frame(&keys, &mut server),
        )
        .await
        .expect("a synchronized client must send the third request");
        server
            .write_all(&server_frame(&keys, KIND_REPLY, third.typ, &[0x42]))
            .await
            .unwrap();
    });

    assert!(matches!(c.request(148, &[]).await, Err(Error::Timeout)));
    release_first.send(()).unwrap();
    assert!(matches!(c.request(149, &[]).await, Err(Error::Timeout)));
    release_second.send(()).unwrap();
    let got = c.request(RQ_MAIN, &[]).await.unwrap();
    assert_eq!(got, [0x42]);
    srv.await.unwrap();
}

#[tokio::test]
async fn partial_reply_timeout_marks_connection_broken() {
    let (client, mut server) = duplex(1 << 16);
    let mut c = Conn::for_test(client, Duration::from_millis(50));
    let srv = tokio::spawn(async move {
        let keys = Keys::default_keys();
        let first = read_client_frame(&keys, &mut server).await;
        let out = server_frame(&keys, KIND_REPLY, first.typ, &[1, 2, 3, 4]);
        server.write_all(&out[..10]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        server.write_all(&out[10..]).await.unwrap();
        let second = tokio::time::timeout(
            Duration::from_millis(100),
            read_client_frame(&keys, &mut server),
        )
        .await;
        assert!(second.is_err(), "a broken client must not write a request");
    });

    let err = c.request(148, &[]).await.unwrap_err();
    assert!(matches!(err, Error::Timeout), "{err:?}");
    c.set_request_timeout(Duration::from_secs(1));
    let err = c.request(RQ_MAIN, &[]).await.unwrap_err();
    assert!(
        matches!(err, Error::Closed) && err.is_transport(),
        "partial reply must not become a CRC error: {err:?}"
    );
    srv.await.unwrap();
}

/// Replies of several abandoned requests are skipped in order.
#[tokio::test]
async fn abandoned_replies_are_skipped_in_order() {
    let (client, mut server) = duplex(1 << 16);
    let mut c = Conn::for_test(client, Duration::from_millis(30));
    for t in [148, 149] {
        assert!(matches!(c.request(t, &[]).await, Err(Error::Timeout)));
    }
    let keys = Keys::default_keys();
    for _ in 0..2 {
        read_client_frame(&keys, &mut server).await;
    }
    for t in [148, 149] {
        server
            .write_all(&server_frame(&keys, KIND_REPLY, t, &[]))
            .await
            .unwrap();
    }
    server
        .write_all(&server_frame(&keys, KIND_REPLY, RQ_MAIN, &[7]))
        .await
        .unwrap();
    c.set_request_timeout(Duration::from_secs(5));
    assert_eq!(c.request(RQ_MAIN, &[]).await.unwrap(), [7]);
}

/// A frame of another type means the abandoned reply will not come: the list is dropped and the
/// frame kept (here it is the reply of the next request, which must still be accepted).
#[tokio::test]
async fn abandoned_list_dropped_on_other_frame() {
    let (client, mut server) = duplex(1 << 16);
    let mut c = Conn::for_test(client, Duration::from_millis(30));
    assert!(matches!(c.request(148, &[]).await, Err(Error::Timeout)));
    let keys = Keys::default_keys();
    read_client_frame(&keys, &mut server).await;
    // The abandoned reply never comes; the server answers only the next request.
    server
        .write_all(&server_frame(&keys, KIND_REPLY, RQ_MAIN, &[1]))
        .await
        .unwrap();
    c.set_request_timeout(Duration::from_secs(5));
    assert_eq!(c.request(RQ_MAIN, &[]).await.unwrap(), [1]);
    assert!(c.abandoned.is_empty());
    // A later reply of the dropped type is no longer skipped.
    server
        .write_all(&server_frame(&keys, KIND_REPLY, 148, &[]))
        .await
        .unwrap();
    let err = c.request(RQ_TIME, &[]).await.unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err}");
}

#[tokio::test]
async fn request_counts_ordinary_requests_only() {
    let (client, mut server) = duplex(1 << 16);
    let mut c = Conn::for_test(client, Duration::from_millis(20));
    let _ = c.request(RQ_TIME, &[]).await;
    let _ = c.request(RQ_RELOGIN, &[]).await;
    let _ = c.request(RQ_RECOVER, &[]).await;
    assert_eq!((c.last_seq(), c.last_type()), (1, RQ_TIME));
    let keys = Keys::default_keys();
    for want in [RQ_TIME, RQ_RELOGIN, RQ_RECOVER] {
        let f = read_client_frame(&keys, &mut server).await;
        assert_eq!((f.typ, f.kind()), (want, KIND_REQUEST));
    }
}

fn assert_send<T: Send>(_: T) {}

/// The request futures must be `Send` so the client actor can spawn them.
#[allow(dead_code)]
fn request_futures_are_send(mut c: Conn<DuplexStream>, s: DuplexStream, s2: DuplexStream) {
    assert_send(c.request(RQ_TIME, &[]));
    assert_send(c.request_frame(RQ_MAIN, &[]));
    assert_send(c.send_only(RQ_LOGOUT, &[]));
    assert_send(c.time());
    assert_send(c.startup());
    assert_send(c.main());
    assert_send(c.subscribe(&[]));
    assert_send(Conn::login(s, &Config::default()));
    assert_send(c.transact(crate::session::TxKind::NEW_ORDER, &[]));
    assert_send(c.transactions_in_progress());
    assert_send(c.restore(s2, "L"));
    assert_send(c.change_password("a", "b"));
    assert_send(c.history_ext(&[]));
    assert_send(c.inquire_ut(0));
    assert_send(c.inquire_ut_compressed(0));
    assert_send(c.client_limits(1));
    assert_send(c.make_cond_own(1));
    assert_send(c.option_families(1));
    assert_send(c.family_strikes(1, 1));
    assert_send(c.family_options(1, "", 1, 1));
    assert_send(c.certain_options(&[]));
    assert_send(c.sec_spec(&[]));
    assert_send(c.subscribe_ticks(&[]));
    assert_send(c.poll_ticks(&[]));
}

/// A reply shorter than its layout is a protocol error, not a transport one.
#[tokio::test]
async fn short_login_reply_is_not_transport() {
    let (client, mut server) = duplex(1 << 16);
    tokio::spawn(async move {
        let keys = Keys::default_keys();
        read_client_frame(&keys, &mut server).await;
        // Challenge length 8 but no challenge bytes.
        let out = server_frame(&keys, KIND_REPLY, RQ_LOGIN, &[0, 8]);
        server.write_all(&out).await.unwrap();
    });
    let err = Conn::login(client, &cfg()).await.err().unwrap();
    assert!(matches!(err, Error::ShortBuffer), "{err}");
    assert!(!err.is_transport());
}

/// A request timeout that fires while the frame is only partly written leaves the stream out
/// of frame sync: the connection is marked broken, so the next request fails with a transport
/// error (the trigger of the recovery) and writes nothing, and the transaction path reports a
/// definite failure (nothing was sent). A short recovery on a fresh stream clears the mark.
#[tokio::test]
async fn partial_write_timeout_marks_connection_broken() {
    let (client, mut server) = duplex(64);
    let mut c = Conn::for_test(client, Duration::from_millis(50));
    // 1000 bytes cannot pass a 64-byte pipe nobody reads: the write stalls midway.
    let err = c.request(RQ_TIME, &[0x55; 1000]).await.unwrap_err();
    assert!(matches!(err, Error::Timeout), "{err:?}");
    assert!(err.is_transport());
    let mut partial = vec![0u8; 64];
    let n = server.read(&mut partial).await.unwrap();
    assert!(n > 0 && n < 1000, "a partial frame of {n} bytes");

    let seq = c.last_seq();
    let err = c.request(RQ_TIME, &[]).await.unwrap_err();
    assert!(
        matches!(err, Error::Closed) && err.is_transport(),
        "{err:?}"
    );
    let failure = c.exchange_tracked(RQ_TIME, &[]).await.unwrap_err();
    assert!(!failure.write_attempted, "nothing may be written");
    assert!(c.send_only(RQ_TIME, &[]).await.is_err());
    assert_eq!(c.last_seq(), seq, "refused requests are not counted");
    // Nothing more reached the server.
    let more = tokio::time::timeout(Duration::from_millis(50), server.read(&mut partial)).await;
    assert!(
        more.is_err(),
        "unexpected bytes after the broken mark: {more:?}"
    );
}

/// A write that fails outright (the peer is gone) also marks the connection broken.
#[tokio::test]
async fn write_error_marks_connection_broken() {
    let (client, server) = duplex(64);
    drop(server);
    let mut c = Conn::for_test(client, Duration::from_secs(5));
    let err = c.request(RQ_TIME, &[]).await.unwrap_err();
    assert!(err.is_transport(), "{err:?}");
    let err = c.request(RQ_TIME, &[]).await.unwrap_err();
    assert!(matches!(err, Error::Closed), "{err:?}");
}
