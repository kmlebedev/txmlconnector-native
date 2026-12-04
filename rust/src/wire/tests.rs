use super::*;

fn unhex(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap()
}

#[test]
fn crc16_vectors() {
    assert_eq!(crc16(b"123456789"), 0x29b1);
    assert_eq!(crc16(&[]), 0xffff);
}

/// RQ_LOGIN packets captured from the DLL connecting to a local listener.
const CAPTURED_LOGIN: [(&str, &str, &str); 3] = [
    (
        "TESTLOGIN",
        "78004e0001021c544553544c4f47494e00ffe8",
        "e920e526b0d5603b9021ab352b9268fca36d964c861698e8f82e56",
    ),
    (
        "AAAAAAAAAAAA",
        "78004e0001021c41414141414141414141414100ffe8",
        "e920e5233082ba419021ab352b9268e9a77f8341881090e7b990ff530c8d",
    ),
    (
        "A",
        "78004e0001021c4100ffe8",
        "e920e53e108c5c5b9021ab352b9268e9e6c12a",
    ),
];

#[test]
fn encode_matches_captured_requests() {
    for (login, payload, wire) in CAPTURED_LOGIN {
        let frame = Frame {
            flags: KIND_REQUEST,
            typ: 1,
            payload: unhex(payload),
        };
        let got = Keys::default_keys()
            .encode(Direction::ClientToServer, &frame)
            .unwrap();
        assert_eq!(hex::encode(&got), wire, "{login}");
        let (f, used) = Keys::default_keys()
            .decode_bytes(Direction::ClientToServer, &got)
            .unwrap();
        assert_eq!(used, got.len());
        assert!(f.typ == 1 && f.kind() == KIND_REQUEST && hex::encode(&f.payload) == payload);
    }
}

#[tokio::test]
async fn decode_reply_accepted_by_dll() {
    // The DLL accepted this server reply and traced its payload as 0,8,1,...,8.
    let raw = unhex("d7c6c64985ed4716d5cfc74138835a3ee034");
    let keys = Keys::default_keys();
    let f = keys
        .decode(Direction::ServerToClient, &mut raw.as_slice())
        .await
        .unwrap();
    assert!(f.kind() == KIND_REPLY && f.typ == 1);
    assert_eq!(hex::encode(&f.payload), "00080102030405060708");
    let enc = keys.encode(Direction::ServerToClient, &f).unwrap();
    assert_eq!(enc, raw);
}

#[tokio::test]
async fn decode_rejects_corruption() {
    let raw = unhex(CAPTURED_LOGIN[0].2);
    let keys = Keys::default_keys();
    let mut hdr = raw.clone();
    hdr[6] ^= 1;
    let err = keys
        .decode(Direction::ClientToServer, &mut hdr.as_slice())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::HeaderCrc), "header corruption: {err}");
    let mut body = raw.clone();
    *body.last_mut().unwrap() ^= 1;
    let err = keys
        .decode(Direction::ClientToServer, &mut body.as_slice())
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::PayloadCrc { frame } if frame.typ == 1 && frame.kind() == KIND_REQUEST),
        "payload corruption: {err}"
    );
    // Truncation, async and sync.
    let err = keys
        .decode(Direction::ClientToServer, &mut &raw[..raw.len() - 1])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Truncated));
    let err = keys
        .decode_bytes(Direction::ClientToServer, &raw[..4])
        .unwrap_err();
    assert!(matches!(err, Error::Truncated));
    // A partial header is Truncated; only a close at a frame boundary is Eof.
    let err = keys
        .decode(Direction::ClientToServer, &mut &raw[..3])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Truncated), "partial header: {err}");
    let err = keys
        .decode(Direction::ClientToServer, &mut &raw[..0])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Eof), "empty stream: {err}");
    let err = keys
        .decode_bytes(Direction::ClientToServer, &[])
        .unwrap_err();
    assert!(matches!(err, Error::Eof));
}

#[test]
fn packed_int_matches_dll() {
    // Encodings traced by the DLL as L:16782022, L:-2130466624 and L:0.
    for (v, h) in [
        (16782022i32, "632c0110"),
        (-2130466624, "0c74c5ef07"),
        (0, "00"),
    ] {
        let mut w = Writer::new();
        w.int32(v);
        assert_eq!(hex::encode(w.bytes()), h, "int32({v})");
        assert_eq!(Reader::new(w.bytes()).int32().unwrap(), v);
    }
}

#[test]
fn packed_int_round_trip() {
    let cases = [
        1i64,
        -1,
        15,
        16,
        -16,
        4242,
        i64::from(i32::MAX),
        i64::from(i32::MIN) + 1,
        (1 << 52) - 1,
        1 << 52,
        (1 << 60) - 1,
        -((1 << 60) - 1),
        i64::MAX,
        i64::MIN + 1,
    ];
    for v in cases {
        let mut w = Writer::new();
        w.int64(v);
        assert_eq!(Reader::new(w.bytes()).int64().unwrap(), v, "{v}");
    }
    let mut w = Writer::new();
    w.int32(i32::MIN);
    assert_eq!(Reader::new(w.bytes()).int32().unwrap(), i32::MIN);
    // Count 7 means eight extra bytes for 64-bit fields (FUN_1801bd9b0).
    let mut w = Writer::new();
    w.int64(i64::MAX);
    let b = w.bytes();
    assert!(b.len() == 9 && b[0] & 7 == 7, "{b:02x?}");
}

#[test]
fn string_limits() {
    let mut w = Writer::new();
    w.string("TESTLOGINLONGER", 12);
    assert_eq!(w.bytes(), b"TESTLOGINLON\x00");
    let mut r = Reader::new(b"abc\x00rest");
    assert!(r.string(2).is_err());
    assert_eq!(r.string(3).unwrap(), "abc");
    assert_eq!(r.len(), 4);
}

/// The S>C direction keeps the header flags (0x82 = reply + plain payload) and sends the
/// payload unencrypted, while the client direction masks the plain bit - the client never
/// sends plain payloads.
#[tokio::test]
async fn encode_server_plain_payload() {
    let keys = Keys::default_keys();
    let payload = b"plain payload".to_vec();
    let raw = keys
        .encode(
            Direction::ServerToClient,
            &Frame {
                flags: KIND_REPLY | FLAG_PLAIN,
                typ: 5,
                payload: payload.clone(),
            },
        )
        .unwrap();
    assert_eq!(&raw[HEADER_SIZE..], payload.as_slice());
    let f = keys
        .decode(Direction::ServerToClient, &mut raw.as_slice())
        .await
        .unwrap();
    assert!(f.flags & FLAG_PLAIN != 0 && f.kind() == KIND_REPLY && f.typ == 5);
    assert_eq!(f.payload, payload);

    let raw = keys
        .encode(
            Direction::ClientToServer,
            &Frame {
                flags: KIND_REQUEST | FLAG_PLAIN,
                typ: 5,
                payload: payload.clone(),
            },
        )
        .unwrap();
    assert_ne!(&raw[HEADER_SIZE..], payload.as_slice());
    let f = keys
        .decode(Direction::ClientToServer, &mut raw.as_slice())
        .await
        .unwrap();
    assert!(f.flags & FLAG_PLAIN == 0 && f.kind() == KIND_REQUEST && f.typ == 5);
    assert_eq!(f.payload, payload);
}
