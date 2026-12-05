//! Port of `native/recover.go`: restoring the session after a lost link.
//!
//! Two paths, as in the DLL (docs/protocol/connect.md):
//! - the short recovery `recover`, run by [`Client::run`] on a transport error: a fresh
//!   connection, RQ_RELOGIN on the default keys with the strict SID check, then RQ_RECOVER on
//!   the saved session keys. The catalog and the subscriptions are kept (the server keeps the
//!   session). Attempts start at once and repeat every second until session_timeout;
//! - the full login [`Client::reconnect`] (Go `relogin`), which the DLL leaves to the XML
//!   client after "Request timeout.": a new login, the load, a rebuilt catalog and the
//!   subscriptions restored by [`Symbol`](crate::model::Symbol).

use std::time::Duration;

use tokio::time::Instant;

use super::{Client, default_dial, effective_session_ttl, normalize_request_timeout};
use crate::session::{Config, Conn, RQ_RECOVER, SubscribeItem};
use crate::{Error, Result};

/// The pause between recovery attempts, recovered from FUN_180355d50 / FUN_1803d27b0: the
/// first attempt is immediate, then a fixed 1 s (there is no exponential growth in the DLL).
const RECOVERY_RETRY_PAUSE: Duration = Duration::from_secs(1);
/// The connect timeout of one attempt is min(remaining window, 10 s).
const RECOVERY_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Reports whether `err` means the TCP link is unusable, so `run` should try to restore the
/// session (Go `isTransportError`). Protocol errors (a bad server response) are returned to the
/// caller instead.
pub(crate) fn is_transport_error(err: &Error) -> bool {
    err.is_transport()
}

/// Reports the recovery errors the DLL treats as fatal at once (Go `isFatalRecoverError`,
/// docs/protocol/connect.md, "Recover unavailable."):
/// - BYE from the server (-0xd);
/// - a wrong RELOGIN or RECOVER reply ("Incorrect server RELOGIN/RECOVER response");
/// - a payload CRC failure only when the damaged frame is the RQ_RECOVER reply (type 0x40).
///
/// A SID mismatch (-0xe) and a header CRC are not fatal: the DLL keeps retrying them until
/// session_timeout and only then raises "Request timeout.".
///
/// Not in Go, because this client keeps one session task instead of swapping `c.conn`: a closed
/// client ([`Error::ClientClosed`]), a stopped session task ([`Error::Closed`] from the restore)
/// and a connection detached by a failed reconnect ([`Error::NotConnected`]) can never recover
/// either, so they end the loop at once instead of redialing for the whole window.
pub(crate) fn is_fatal_recover_error(err: &Error) -> bool {
    matches!(
        err.root(),
        Error::Bye { .. }
            | Error::IncorrectRelogin
            | Error::IncorrectRecover
            | Error::ClientClosed
            | Error::Closed
            | Error::NotConnected
    ) || matches!(err.root(), Error::PayloadCrc { typ } if *typ == RQ_RECOVER)
}

impl Client {
    /// Restores the session after a transport failure the way the DLL does (Go `recover`):
    /// attempts start at once and repeat every second until session_timeout; a fatal refusal
    /// or the expired window returns [`Error::RecoveryTimeout`] with the last attempt error.
    pub(crate) async fn recover(&self) -> Result<()> {
        let limit = self.session_timeout();
        let deadline = Instant::now() + limit;
        let mut last: Option<Error> = None;
        let mut attempt = 1u32;
        loop {
            if attempt > 1 {
                tokio::time::sleep(RECOVERY_RETRY_PAUSE).await;
            }
            let now = Instant::now();
            // Go breaks on `time.Now().After(deadline)`; on a real clock the attempt after the
            // last full second always lands past the deadline. `>=` keeps that under a paused
            // clock instead of making an attempt with no time left.
            if now >= deadline {
                break;
            }
            let remaining = (deadline - now).min(RECOVERY_CONNECT_TIMEOUT);
            match self.short_recover(remaining).await {
                Ok(()) => return Ok(()),
                Err(e) => {
                    let fatal = is_fatal_recover_error(&e);
                    last = Some(e);
                    if fatal {
                        break;
                    }
                }
            }
            attempt += 1;
        }
        let last =
            last.unwrap_or_else(|| Error::Protocol("no attempt within the session timeout".into()));
        Err(Error::RecoveryTimeout {
            ttl: limit,
            last: Box::new(last),
        })
    }

    /// One DLL short-recovery attempt on a fresh connection (Go `shortRecover`), bounded by
    /// `limit`: the dial here, the RQ_RELOGIN/RQ_RECOVER exchange inside the session task.
    async fn short_recover(&self, limit: Duration) -> Result<()> {
        if let Some(e) = self.terminal_error() {
            return Err(e);
        }
        // Go: "session connection is gone" once a failed relogin detached the connection.
        if self.lock().detached {
            return Err(Error::NotConnected);
        }
        // One deadline for the whole attempt, as Go's attemptCtx: the dial and the
        // RQ_RELOGIN/RQ_RECOVER exchange share it.
        let deadline = Instant::now() + limit;
        let cfg = &self.inner.cfg;
        let dial = cfg.dial.clone().unwrap_or_else(default_dial);
        let stream = match tokio::time::timeout_at(deadline, dial(cfg.address.clone())).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => return Err(Error::Io(e).context("dial")),
            Err(_) => return Err(Error::DeadlineExceeded.context("dial")),
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            // Go: the expired attempt context fails the first write of Restore.
            return Err(Error::DeadlineExceeded);
        }
        // A failed attempt drops (closes) the stream inside the session task.
        match self
            .inner
            .conn
            .restore(stream, cfg.login.clone(), left)
            .await
        {
            // Go `ctxErr`: a timeout at the attempt deadline (not the shorter request
            // timeout) reports the context error.
            Err(Error::Timeout) if Instant::now() >= deadline => Err(Error::DeadlineExceeded),
            r => r,
        }
    }

    /// Performs the full connect the DLL leaves to the XML client after the recovery window
    /// expired ("Request timeout."): a new connection, login, the reload of the dictionaries
    /// and the snapshot, a rebuilt catalog and the subscriptions restored by symbol (Go
    /// `Reconnect`). Call it after [`Client::run`] returned [`Error::RecoveryTimeout`]; the
    /// trade dedup state survives, so replayed trades are dropped. It also clears a terminal
    /// session failure.
    ///
    /// The new session replaces the client store, the positions, the order store and the
    /// RQ_SEC_SPEC cache. While it loads, [`Client::subscribe`] fails at once. If the load or
    /// the resubscribe fails, the new connection is detached: later requests (and
    /// [`Client::run`]) fail with [`Error::NotConnected`] until the next `reconnect`.
    ///
    /// The reconnect runs on its own task: dropping the returned future does not interrupt it
    /// (an interrupted reconnect would leave the client half-replaced and refusing subscribe),
    /// it completes or fails in the background. After [`Client::close`] or [`Client::logout`] it
    /// is refused with [`Error::ClientClosed`] without dialing.
    pub async fn reconnect(&self) -> Result<()> {
        if self.is_closed() {
            return Err(Error::ClientClosed);
        }
        let c = self.clone();
        match tokio::spawn(async move { c.relogin().await }).await {
            Ok(r) => r,
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            // The task is never aborted; a runtime shutting down cancels it.
            Err(_) => Err(Error::Closed),
        }
    }

    /// Go `relogin`: opens a new session with the configured credentials and restores the
    /// client state on it.
    async fn relogin(&self) -> Result<()> {
        // An explicit reconnect starts a new session and clears a previous fatal.
        self.clear_fatal();
        let cfg = &self.inner.cfg;
        // change_pass replaces the saved password for this login.
        let password = self.lock().password.clone();
        let dial = cfg.dial.clone().unwrap_or_else(default_dial);
        let stream = dial(cfg.address.clone())
            .await
            .map_err(|e| Error::Io(e).context("dial"))?;
        let login = Config {
            login: cfg.login.clone(),
            password,
            client: cfg.client.clone(),
            request_timeout: cfg.request_timeout,
        };
        // A failed login drops (closes) the stream.
        let (mut conn, info) = Conn::login(stream, &login)
            .await
            .map_err(|e| e.context("login"))?;
        conn.set_request_timeout(normalize_request_timeout(
            cfg.request_timeout,
            effective_session_ttl(cfg.session_timeout, Some(&info)),
        ));
        // Mark the session as recovering before the new connection is installed (Go sets
        // both under one lock): a subscribe issued while the install waits in the session
        // queue fails fast instead of reaching the new session with the old catalog's secids.
        self.lock().recovering = true;
        // Publish the new connection before the load so its RQ_MAIN polls use it.
        if let Err(e) = self.inner.conn.replace(conn).await {
            self.lock().recovering = false;
            return Err(e);
        }
        {
            let mut s = self.lock();
            s.detached = false;
            s.info = info;
            // The new session brings a new client store, positions, overnight flag, order
            // store and sec spec cache.
            s.accounts.reset();
            s.events.reset_session();
            s.sec_specs.clear();
            // The old history collectors can never complete: wake their waiters.
            s.fail_history_parts(|| Error::Recovered);
        }
        // The load re-runs the on_dictionaries/on_securities callbacks, as Go does (the DLL
        // behaviour here is not recovered yet).
        if let Err(e) = self.load().await {
            return Err(self.fail_relogin(e.context("load")).await);
        }
        if let Err(e) = self.resubscribe().await {
            return Err(self.fail_relogin(e.context("resubscribe")).await);
        }
        self.lock().recovering = false;
        Ok(())
    }

    /// Ends a failed relogin: the new connection is detached (Go `c.conn = nil`), so later
    /// requests fail with [`Error::NotConnected`] and `run` ends instead of recovering a
    /// half-loaded session; the recovering mark is cleared.
    async fn fail_relogin(&self, err: Error) -> Error {
        // Marked before the detach, so a short recovery in flight stops at its next attempt.
        self.lock().detached = true;
        let _ = self.inner.conn.detach().await;
        self.lock().recovering = false;
        err
    }

    /// Re-sends the subscription masks on the new connection, resolving every symbol through
    /// the rebuilt catalog (Go `resubscribe`): the secids of the previous session are not
    /// valid any more. A symbol the new session does not trade is skipped.
    async fn resubscribe(&self) -> Result<()> {
        let items = {
            let s = self.lock();
            let Some(catalog) = s.catalog.as_ref() else {
                return Ok(());
            };
            let mut items: Vec<SubscribeItem> = s
                .subs
                .iter()
                .filter_map(|(sym, &mask)| {
                    let (sec, board) = catalog.lookup(&sym.board, &sym.sec_code)?;
                    Some(SubscribeItem {
                        sec_id: sec.sec_id,
                        board: board.num,
                        mask,
                    })
                })
                .collect();
            items.sort_by_key(|i| (i.sec_id, i.board));
            items
        };
        if items.is_empty() {
            return Ok(());
        }
        // Go takes the spec ids in map order and reverses them; here the sorted order is
        // reversed, which is deterministic.
        let mut spec_ids: Vec<u16> = items.iter().map(|i| i.sec_id).collect();
        spec_ids.reverse();
        self.inner.conn.subscribe(items).await?;
        // The secids changed, so the RQ_SEC_SPEC cache of the old connection is stale: refetch
        // it best-effort (the DLL does the same after the resubscribe; a failure must not
        // break the recovery).
        let _ = self.load_sec_specs(spec_ids).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::model::Symbol;
    use crate::session::{RQ_MAIN, RQ_SUBSCRIBE};
    use crate::testserver::{LOGIN, PASSWORD, Server};
    use crate::testutil::fixture;

    /// Go `relogin` resets the order store and `resetAccountsLocked` the R_SEC_RATE prices,
    /// the tick deltas and the pending news body request: none of them may leak into the new
    /// session. The news store is kept, as in Go.
    #[tokio::test]
    async fn relogin_resets_session_state() {
        let mut srv = Server::new();
        srv.startup = fixture("records/testdata/startup-demo.hex");
        let srv = Arc::new(srv);
        let cfg = super::super::ClientConfig {
            login: LOGIN.into(),
            password: PASSWORD.into(),
            dial: Some(srv.dialer()),
            ..Default::default()
        };
        let c = Client::dial(cfg).await.unwrap();
        c.lock().events.seed_session_for_test();
        c.lock().sec_specs.insert(26, Default::default());
        assert_eq!(c.lock().events.session_is_clear(), Some(false));
        c.reconnect().await.unwrap();
        assert_eq!(c.lock().events.session_is_clear(), Some(true));
        assert!(c.lock().sec_specs.is_empty());
    }

    /// Go `changeSubscription` refuses while `relogin` replaces the session, before anything
    /// is sent.
    #[tokio::test]
    async fn subscribe_fails_while_recovering() {
        let mut srv = Server::new();
        srv.startup = fixture("records/testdata/startup-demo.hex");
        srv.snapshot = fixture("records/testdata/main1-demo.hex.gz");
        let srv = Arc::new(srv);
        let cfg = super::super::ClientConfig {
            login: LOGIN.into(),
            password: PASSWORD.into(),
            dial: Some(srv.dialer()),
            ..Default::default()
        };
        let c = Client::dial(cfg).await.unwrap();
        c.lock().recovering = true;
        let err = c
            .subscribe_all_trades(&[Symbol::new("TQBR", "SBER")])
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Recovering), "{err:?}");
        assert_eq!(err.to_string(), "transaq: connection is being recovered");
        assert!(!err.is_connection_lost());
        assert!(srv.requests().iter().all(|r| r.typ != RQ_SUBSCRIBE));
        c.lock().recovering = false;
        c.subscribe_all_trades(&[Symbol::new("TQBR", "SBER")])
            .await
            .unwrap();
        assert!(c.lock().subs.contains_key(&Symbol::new("TQBR", "SBER")));
    }

    /// Go `TestRecoverFatalClassification`: BYE and a wrong RELOGIN/RECOVER response throw at
    /// once; a payload CRC is fatal only for the RQ_RECOVER reply (type 0x40); a SID mismatch,
    /// a header CRC and a dial failure are retried until the window expires.
    #[test]
    fn fatal_classification_table() {
        let detail = |base: Error| Error::Detail {
            base: Box::new(base),
            detail: "x".into(),
        };
        let cases = [
            (
                "bye",
                Error::Bye {
                    reason: String::new(),
                },
                true,
            ),
            ("incorrect relogin", detail(Error::IncorrectRelogin), true),
            ("incorrect recover", detail(Error::IncorrectRecover), true),
            (
                "payload crc of rq_recover",
                Error::PayloadCrc { typ: RQ_RECOVER },
                true,
            ),
            (
                "payload crc of rq_main",
                Error::PayloadCrc { typ: RQ_MAIN },
                false,
            ),
            ("header crc", Error::HeaderCrc, false),
            ("client closed", Error::ClientClosed, true),
            ("session task stopped", Error::Closed, true),
            ("detached", Error::NotConnected, true),
            ("not same server", detail(Error::NotSameServer), false),
            (
                "dial",
                Error::Io(std::io::Error::other("connection refused")).context("dial"),
                false,
            ),
        ];
        for (name, err, fatal) in cases {
            assert_eq!(is_fatal_recover_error(&err), fatal, "{name}: {err}");
        }
    }

    /// Go `isTransportError`: EOF, unexpected EOF, a closed connection, BYE, I/O and timeouts
    /// start the recovery; protocol errors and CRC failures end `run`.
    #[test]
    fn transport_classification() {
        for e in [
            Error::Eof,
            Error::UnexpectedEof,
            Error::Closed,
            Error::Timeout,
            Error::Bye {
                reason: "04".into(),
            },
            Error::Io(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
            Error::Eof.context("RQ_MAIN"),
            // Go's context.DeadlineExceeded implements net.Error.
            Error::DeadlineExceeded,
            Error::DeadlineExceeded.context("dial"),
        ] {
            assert!(is_transport_error(&e), "{e:?}");
        }
        for e in [
            Error::Protocol("incorrect server response".into()),
            Error::HeaderCrc,
            Error::PayloadCrc { typ: RQ_MAIN },
            Error::ShortBuffer,
            Error::NotSameServer,
            Error::ChangePasswordFatal,
            Error::NotConnected,
        ] {
            assert!(!is_transport_error(&e), "{e:?}");
        }
    }
}
