//! The crate error (Go: the `error` values of `native/session`, `native/recover.go` and the
//! client). `Display` texts equal the Go `Error()` strings.

use crate::model::TransactionId;
use crate::{crypto, wire};

/// Result alias of the crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Everything the client can fail with.
///
/// Transport failures keep the distinctions Go's `isTransportError` (native/recover.go) relies
/// on: [`Error::Eof`] (clean close at a frame boundary, `io.EOF`), [`Error::UnexpectedEof`]
/// (`io.ErrUnexpectedEOF`), [`Error::Closed`] (`net.ErrClosed`), [`Error::Bye`]
/// (`session.ErrBye`) and I/O or timeout failures (`net.Error`). See `Error::is_transport`.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A non-zero RQ_PWD status, a rejecting RQ_LOGIN flag or the reason byte of a BYE that
    /// answers RQ_PWD. `text` is the server's own text (status 0x0e) or the DLL table text,
    /// empty when there is none.
    #[error("{}", login_text(*.code, .text))]
    Login {
        /// The status or reason code.
        code: i32,
        /// Description, possibly empty.
        text: String,
    },
    /// A BYE frame; `reason` is its payload in lowercase hex (empty when there is none).
    #[error("{}", bye_text(.reason))]
    Bye {
        /// Payload of the BYE frame, hex.
        reason: String,
    },
    /// The request timeout elapsed.
    #[error("i/o timeout")]
    Timeout,
    /// The transaction may have reached the server but no valid reply was received; it must
    /// never be retried automatically.
    #[error("transaq: transaction {} outcome is unknown", .transaction_id.0)]
    OutcomeUnknown {
        /// The local transaction number.
        transaction_id: TransactionId,
    },
    /// A known rejection: the server answered with a non-zero RSM code.
    #[error("transaq: transaction rejected (RSM code {code}): {message}")]
    Transaction {
        /// The RSM code.
        code: u8,
        /// The DLL text of the code.
        message: String,
    },
    /// A non-empty server text reply (the DLL `<message>` text).
    #[error("{0}")]
    ServerText(String),
    /// A reconnect to a server with another SID.
    #[error("transaq: reconnect to a different server")]
    NotSameServer,
    /// The DLL "Incorrect server RELOGIN response." throw.
    #[error("transaq: incorrect server RELOGIN response")]
    IncorrectRelogin,
    /// The DLL "Incorrect server RECOVER response" throw.
    #[error("transaq: incorrect server RECOVER response")]
    IncorrectRecover,
    /// The recovery window (session_timeout) expired; carries the last attempt error.
    #[error("transaq: session recovery timeout: {0}")]
    RecoveryTimeout(Box<Error>),
    /// The DLL's fatal empty/incorrect RQ_CHANGE_PWD reply.
    #[error("RQ_CHANGE_PWD: empty/incorrect server reply (fatal, connection closed)")]
    ChangePasswordFatal,
    /// A request the DLL or this client does not support.
    #[error("{0}")]
    Unsupported(String),
    /// A bad argument of a command.
    #[error("{0}")]
    InvalidArgument(String),
    /// The connection or client is closed.
    #[error("use of closed network connection")]
    Closed,
    /// An error returned by a user handler.
    #[error(transparent)]
    Handler(Box<dyn std::error::Error + Send + Sync>),
    /// A malformed or unexpected server reply.
    #[error("{0}")]
    Protocol(String),
    /// An I/O failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The stream ended at a frame boundary (Go `io.EOF`).
    #[error("EOF")]
    Eof,
    /// The stream ended inside a frame (Go `io.ErrUnexpectedEOF`).
    #[error("unexpected EOF")]
    UnexpectedEof,
    /// The header checksum of a received frame does not match.
    #[error("wire: header checksum mismatch")]
    HeaderCrc,
    /// The payload checksum of a received frame does not match; `typ` is the type of the
    /// damaged frame (the DLL treats a damaged RQ_RECOVER reply, type 0x40, as fatal).
    #[error("wire: payload checksum mismatch")]
    PayloadCrc {
        /// Type byte of the damaged frame.
        typ: u8,
    },
    /// A frame payload exceeds the protocol limit.
    #[error("wire: payload too large")]
    TooLarge,
}

fn login_text(code: i32, text: &str) -> String {
    if text.is_empty() {
        format!("transaq login failed: code {code}")
    } else {
        format!("transaq login failed: code {code}: {text}")
    }
}

fn bye_text(reason: &str) -> String {
    const BASE: &str = "transaq: connection closed by server (BYE)";
    if reason.is_empty() {
        BASE.to_owned()
    } else {
        format!("{BASE}: reason {reason}")
    }
}

impl Error {
    /// Reports whether the TCP link is unusable, so the recovery loop should try to restore the
    /// session (Go `isTransportError`): EOF, unexpected EOF, a closed connection, BYE, and any
    /// I/O failure or timeout. Protocol errors (a bad server response, a CRC failure) are not.
    #[allow(dead_code)] // consumed by the recovery loop (later task)
    pub(crate) fn is_transport(&self) -> bool {
        matches!(
            self,
            Error::Eof
                | Error::UnexpectedEof
                | Error::Closed
                | Error::Bye { .. }
                | Error::Io(_)
                | Error::Timeout
        )
    }
}

impl From<wire::Error> for Error {
    fn from(e: wire::Error) -> Self {
        match e {
            wire::Error::HeaderCrc => Error::HeaderCrc,
            wire::Error::PayloadCrc { frame } => Error::PayloadCrc { typ: frame.typ },
            wire::Error::TooLarge => Error::TooLarge,
            wire::Error::Truncated => Error::UnexpectedEof,
            wire::Error::Eof => Error::Eof,
            wire::Error::Io(e) => Error::Io(e),
        }
    }
}

impl From<crypto::Error> for Error {
    fn from(e: crypto::Error) -> Self {
        Error::Protocol(e.to_string())
    }
}
