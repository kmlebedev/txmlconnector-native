//! The crate error (Go: the `error` values of `native/session`, `native/recover.go` and the
//! client). `Display` texts equal the Go `Error()` strings.

use std::time::Duration;

use crate::model::LocalTransactionId;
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
    #[error("transaq: transaction {} outcome is unknown: {cause}", .local_id.0)]
    OutcomeUnknown {
        /// The process-local number of the transaction: never on the wire and not a server
        /// transaction number (see [`LocalTransactionId`]).
        local_id: LocalTransactionId,
        /// Why no valid reply was received.
        cause: Box<Error>,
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
    #[error(
        "transaq: connection lost and not recovered within {}: {last}",
        fmt_go_duration(*.ttl)
    )]
    RecoveryTimeout {
        /// The session timeout that expired.
        ttl: Duration,
        /// The last recovery attempt error.
        last: Box<Error>,
    },
    /// The initial snapshot (state record 0x05 and tail) was not accepted within
    /// `ClientConfig::snapshot_timeout` (Go `ErrSnapshotTimeout`).
    #[error("transaq: snapshot load timeout")]
    SnapshotTimeout,
    /// The DLL's fatal empty/incorrect RQ_CHANGE_PWD reply.
    #[error("RQ_CHANGE_PWD: empty/incorrect server reply (fatal, connection closed)")]
    ChangePasswordFatal,
    /// A request the DLL or this client does not support.
    #[error("{0}")]
    Unsupported(String),
    /// The DLL refusal of makeordown: the order is not a conditional order of this session
    /// that is still watching (Go `ErrNotOwnCondOrder`).
    #[error("Cannot make specified transaction_id an own conditional order")]
    NotOwnCondOrder,
    /// A bad argument of a command.
    #[error("{0}")]
    InvalidArgument(String),
    /// The connection or client is closed.
    #[error("use of closed network connection")]
    Closed,
    /// The client has no usable session: a failed [`Client::reconnect`](crate::Client::reconnect)
    /// detached it (Go: `c.conn == nil`). Not a transport error, so `run` does not try to
    /// recover; call `reconnect` again.
    #[error("transaq: client is not connected")]
    NotConnected,
    /// A subscribe or history request was refused because [`Client::reconnect`](crate::Client::reconnect)
    /// is replacing the session (Go `errors.New("transaq: connection is being recovered")`).
    /// Not a lost connection: retry once the reconnect has returned.
    #[error("transaq: connection is being recovered")]
    Recovering,
    /// A history request was cut short because a full reconnect replaced the session (Go
    /// `errors.New("transaq: connection was recovered")`).
    #[error("transaq: connection was recovered")]
    Recovered,
    /// A history request was cut short because the client was closed (Go
    /// `errors.New("transaq: client is closed")`).
    #[error("transaq: client is closed")]
    ClientClosed,
    /// The deadline of one recovery attempt (min(remaining window, 10 s)) expired (Go
    /// `context.DeadlineExceeded` of the attempt context; a transport error, as it implements
    /// `net.Error` in Go).
    #[error("context deadline exceeded")]
    DeadlineExceeded,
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
    /// A reply payload was shorter than its layout (Go `wire.ErrShortBuffer`); not a transport
    /// error.
    #[error("wire: short buffer")]
    ShortBuffer,
    /// An error with the Go `fmt.Errorf("op: %w", err)` prefix, kept so that the text of
    /// recovery errors equals Go's. `Error::root` looks through it.
    #[error("{op}: {source}")]
    Context {
        /// The context prefix, for example `RQ_HISTORY_EXT`.
        op: &'static str,
        /// The wrapped error.
        source: Box<Error>,
    },
    /// An error with the Go `fmt.Errorf("%w: detail", err)` suffix (a sentinel plus detail).
    /// `Error::root` looks through it.
    #[error("{base}: {detail}")]
    Detail {
        /// The wrapped sentinel error.
        base: Box<Error>,
        /// The detail text.
        detail: String,
    },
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

/// Formats a duration like Go's `time.Duration.String()` (`2m0s`, `1m30s`, `20s`, `500ms`,
/// `1h0m0s`, `1.5s`, `0s`).
pub(crate) fn fmt_go_duration(d: Duration) -> String {
    let ns = d.as_nanos();
    if ns == 0 {
        return "0s".to_owned();
    }
    // Trims trailing zeros of a fraction: frac digits of `v` scaled by 10^digits.
    fn frac(v: u128, digits: u32) -> String {
        let unit = 10u128.pow(digits);
        let (i, f) = (v / unit, v % unit);
        if f == 0 {
            return i.to_string();
        }
        let f = format!("{f:0width$}", width = digits as usize);
        format!("{i}.{}", f.trim_end_matches('0'))
    }
    if ns < 1_000 {
        return format!("{ns}ns");
    }
    if ns < 1_000_000 {
        return format!("{}µs", frac(ns, 3));
    }
    if ns < 1_000_000_000 {
        return format!("{}ms", frac(ns, 6));
    }
    let secs_ns = ns % 60_000_000_000;
    let total_min = ns / 60_000_000_000;
    let s = format!("{}s", frac(secs_ns, 9));
    if total_min == 0 {
        return s;
    }
    let (h, m) = (total_min / 60, total_min % 60);
    if h == 0 {
        format!("{m}m{s}")
    } else {
        format!("{h}h{m}m{s}")
    }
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
    /// The error under any [`Error::Context`], [`Error::Detail`] and [`Error::OutcomeUnknown`]
    /// wrappers, the Go `errors.Is`/`errors.As` unwrap chain. Match on it to classify an error whose text
    /// carries a Go-style `op: ` prefix, for example `RQ_MAIN: EOF`.
    pub fn root(&self) -> &Error {
        match self {
            Error::Context { source, .. } => source.root(),
            Error::Detail { base, .. } => base.root(),
            Error::OutcomeUnknown { cause, .. } => cause.root(),
            e => e,
        }
    }

    /// Wraps the error with a Go-style `op: ` prefix.
    pub(crate) fn context(self, op: &'static str) -> Error {
        Error::Context {
            op,
            source: Box::new(self),
        }
    }

    /// Reports whether this is the DLL refusal "Unsupported request." of a request the server
    /// protocol does not support (Go `errors.Is(err, session.ErrUnsupportedRequest)`): the
    /// option requests below protocol 0x45. Other [`Error::Unsupported`] values (flags this
    /// client does not encode yet) are not.
    pub fn is_unsupported_request(&self) -> bool {
        matches!(self.root(), Error::Unsupported(text) if text == "Unsupported request.")
    }

    /// Reports whether the TCP link is unusable (Go `isTransportError`): EOF, unexpected EOF, a
    /// closed connection, BYE, and any I/O failure or timeout, under any wrappers. Protocol
    /// errors (a bad server response, a CRC failure), [`Error::NotConnected`],
    /// [`Error::ClientClosed`] and [`Error::Recovering`] are not.
    ///
    /// [`Client::run`](crate::Client::run) uses it to decide on a short recovery. A custom loop
    /// over [`Client::poll`](crate::Client::poll) can classify the same way:
    ///
    /// - `is_connection_lost()` — the link is gone: call
    ///   [`Client::reconnect`](crate::Client::reconnect) (this client exposes no public short
    ///   recovery; `run` does it itself);
    /// - [`Error::NotConnected`] — a failed reconnect detached the session: `reconnect` again;
    /// - [`Error::ClientClosed`] — the client was closed: stop;
    /// - [`Error::Recovering`] — a reconnect is in progress: retry after it returns;
    /// - anything else (match on [`Error::root`]) — a protocol or request error, not a reason
    ///   to reconnect.
    pub fn is_connection_lost(&self) -> bool {
        self.is_transport()
    }

    /// Crate-internal name of [`Error::is_connection_lost`] (Go `isTransportError`).
    pub(crate) fn is_transport(&self) -> bool {
        matches!(
            self.root(),
            Error::Eof
                | Error::UnexpectedEof
                | Error::Closed
                | Error::Bye { .. }
                | Error::Io(_)
                | Error::Timeout
                | Error::DeadlineExceeded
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
            wire::Error::ShortBuffer => Error::ShortBuffer,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `Duration.String()` outputs for values the client produces.
    #[test]
    fn go_duration_format() {
        let cases = [
            (Duration::from_secs(120), "2m0s"),
            (Duration::from_secs(20), "20s"),
            (Duration::from_secs(90), "1m30s"),
            (Duration::from_millis(500), "500ms"),
            (Duration::from_millis(1500), "1.5s"),
            (Duration::from_secs(3600), "1h0m0s"),
            (Duration::from_secs(3661), "1h1m1s"),
            (Duration::from_micros(1500), "1.5ms"),
            (Duration::from_micros(7), "7µs"),
            (Duration::from_nanos(9), "9ns"),
            (Duration::ZERO, "0s"),
        ];
        for (d, want) in cases {
            assert_eq!(fmt_go_duration(d), want, "{d:?}");
        }
    }

    /// The history wake-up errors are plain errors in Go, not link failures: `run` must not try
    /// to recover from them. Only the DLL gate text is the unsupported request.
    #[test]
    fn history_errors_and_unsupported_predicate() {
        assert_eq!(
            Error::Recovered.to_string(),
            "transaq: connection was recovered"
        );
        assert_eq!(Error::ClientClosed.to_string(), "transaq: client is closed");
        assert!(!Error::Recovered.is_transport() && !Error::ClientClosed.is_transport());
        assert_eq!(
            Error::Recovering.to_string(),
            "transaq: connection is being recovered"
        );
        assert!(!Error::Recovering.is_connection_lost());
        assert!(Error::Eof.context("RQ_MAIN").is_connection_lost());
        assert!(matches!(Error::Eof.context("RQ_MAIN").root(), Error::Eof));
        let gate = Error::Unsupported("Unsupported request.".into());
        assert!(gate.is_unsupported_request());
        assert!(
            Error::Unsupported("Unsupported request.".into())
                .context("RQ_CERTAIN_OPTIONS")
                .is_unsupported_request()
        );
        assert!(!Error::Unsupported("other".into()).is_unsupported_request());
        assert!(!Error::NotConnected.is_unsupported_request());
    }

    /// `Context` and `Detail` keep Go's texts and look through for classification, like
    /// `errors.Is`/`errors.As` over `%w`.
    #[test]
    fn wrappers_keep_text_and_classification() {
        let e = Error::Eof.context("RQ_RELOGIN");
        assert_eq!(e.to_string(), "RQ_RELOGIN: EOF");
        assert!(e.is_transport() && matches!(e.root(), Error::Eof));
        let e = Error::Timeout.context("RQ_RECOVER").context("outer");
        assert_eq!(e.to_string(), "outer: RQ_RECOVER: i/o timeout");
        assert!(e.is_transport());
        let e = Error::Detail {
            base: Box::new(Error::NotSameServer),
            detail: "SID 1 instead of 0".into(),
        };
        assert_eq!(
            e.to_string(),
            "transaq: reconnect to a different server: SID 1 instead of 0"
        );
        assert!(!e.is_transport() && matches!(e.root(), Error::NotSameServer));
        let e = Error::RecoveryTimeout {
            ttl: Duration::from_secs(120),
            last: Box::new(Error::Eof.context("RQ_RELOGIN")),
        };
        assert_eq!(
            e.to_string(),
            "transaq: connection lost and not recovered within 2m0s: RQ_RELOGIN: EOF"
        );
    }

    #[test]
    fn outcome_unknown_preserves_cause_classification() {
        let transport_causes = [
            Error::Eof,
            Error::UnexpectedEof,
            Error::Closed,
            Error::Bye {
                reason: String::new(),
            },
            Error::Timeout,
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "reset",
            )),
        ];
        for cause in transport_causes {
            let error = Error::OutcomeUnknown {
                local_id: LocalTransactionId(7),
                cause: Box::new(cause),
            };
            assert!(error.is_connection_lost(), "{error}");
            assert!(matches!(
                error.root(),
                Error::Eof
                    | Error::UnexpectedEof
                    | Error::Closed
                    | Error::Bye { .. }
                    | Error::Timeout
                    | Error::Io(_)
            ));
        }

        for cause in [Error::Protocol("bad reply".into()), Error::ShortBuffer] {
            let error = Error::OutcomeUnknown {
                local_id: LocalTransactionId(7),
                cause: Box::new(cause),
            };
            assert!(!error.is_connection_lost(), "{error}");
        }

        let error = Error::OutcomeUnknown {
            local_id: LocalTransactionId(7),
            cause: Box::new(Error::Eof.context("RQ_TRANSACT")),
        };
        assert!(error.is_connection_lost());
        assert!(matches!(error.root(), Error::Eof));
    }
}
