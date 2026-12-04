//! Shared helpers of the session tests: a scripted server over `tokio::io::duplex` that talks
//! the wire protocol with the default keys.

use tokio::io::{AsyncWriteExt, DuplexStream};

use crate::wire::{Direction, Frame, Keys};

/// The test password of the Go tests (`testserver.Password`).
pub(crate) const TEST_PASSWORD: &str = "TESTPASS";

/// Encodes one server frame.
pub(crate) fn server_frame(keys: &Keys, flags: u8, typ: u8, payload: &[u8]) -> Vec<u8> {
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

/// Reads one client frame, `None` at end of stream.
pub(crate) async fn try_read_client_frame(keys: &Keys, s: &mut DuplexStream) -> Option<Frame> {
    keys.decode(Direction::ClientToServer, s).await.ok()
}

/// Reads one client frame.
pub(crate) async fn read_client_frame(keys: &Keys, s: &mut DuplexStream) -> Frame {
    keys.decode(Direction::ClientToServer, s).await.unwrap()
}

/// Writes one server frame.
pub(crate) async fn write_server_frame(
    keys: &Keys,
    s: &mut DuplexStream,
    flags: u8,
    typ: u8,
    payload: &[u8],
) {
    s.write_all(&server_frame(keys, flags, typ, payload))
        .await
        .unwrap();
}

/// A connection to a server that answers the first request with `reply` (kind reply, same
/// type) and returns that request frame.
pub(crate) fn conn_answering(
    reply: Vec<u8>,
) -> (
    super::login::Conn<DuplexStream>,
    tokio::task::JoinHandle<Frame>,
) {
    let (client, mut server) = tokio::io::duplex(1 << 16);
    let c = super::login::Conn::for_test(client, std::time::Duration::from_secs(5));
    let srv = tokio::spawn(async move {
        let keys = Keys::default_keys();
        let f = read_client_frame(&keys, &mut server).await;
        write_server_frame(&keys, &mut server, crate::wire::KIND_REPLY, f.typ, &reply).await;
        f
    });
    (c, srv)
}
