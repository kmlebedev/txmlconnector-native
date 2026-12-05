//! The byte-stream abstraction of the client: how a connection to the server is opened.
//! Go: `net.Conn` and `ClientConfig.Dial`.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite};

/// A connected, bidirectional byte stream (a TCP socket in production, an in-memory pipe in
/// tests). Implemented for every suitable type.
pub trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send + ?Sized> AsyncStream for T {}

/// Opens a connection to the address (`host:port`). It is called again for every reconnect.
pub type DialFn = Arc<
    dyn Fn(String) -> Pin<Box<dyn Future<Output = io::Result<Box<dyn AsyncStream>>> + Send>>
        + Send
        + Sync,
>;
