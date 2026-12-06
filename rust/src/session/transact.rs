//! Port of `native/session/transact.go`: transaction requests (PDF 3.8). RQ_TRANSACT is a
//! direct reply frame; the release bookkeeping requests are D-only (their reply formats are I).

use std::sync::atomic::{AtomicU64, Ordering};

use tokio::io::{AsyncRead, AsyncWrite};

use super::errortable::transaction_error_text;
use super::login::{Conn, ExchangeFailure};
use crate::model::{LocalTransactionId, TransactionId};
use crate::wire::{self, Reader};
use crate::{Error, Result};

/// RQ_TRANSACT.
pub(crate) const RQ_TRANSACT: u8 = 14;
/// RQ_TRNS_IN_PROGRESS.
#[cfg(test)]
pub(crate) const RQ_TRNS_IN_PROGRESS: u8 = 156;
/// RQ_ENFORCE_TRN_RELEASE.
#[cfg(test)]
pub(crate) const RQ_ENFORCE_TRN_RELEASE: u8 = 157;

/// The transaction kind byte the DLL puts in front of the request body (RE-1 FUN_18039f490; the
/// fixtures start with 01 neworder / 02 cancelorder).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TxKind(pub(crate) u8);

impl TxKind {
    /// TRN_NEWORDER.
    pub(crate) const NEW_ORDER: TxKind = TxKind(1);
    /// TRN_CANCELORDER.
    pub(crate) const CANCEL_ORDER: TxKind = TxKind(2);
    /// TRN_MOVEORDER (S payload 02 01 <txid> 00).
    pub(crate) const MOVE_ORDER: TxKind = TxKind(0x02);
    /// TRN_NEWRPSREPO (O payload prefix 0x04).
    pub(crate) const NEW_RPS_REPO: TxKind = TxKind(0x04);
    /// TRN_NEWREPOORDER (O payload prefix 0x0e).
    pub(crate) const NEW_REPO_ORDER: TxKind = TxKind(0x0e);
    /// The cancel-negdeal TRN code (O payload prefix 0x08).
    pub(crate) const CANCEL_NEG_DEAL: TxKind = TxKind(0x08);
    /// Shares the O prefix 0x08 with cancelnegdeal; the exact TRN code difference is not
    /// recovered (I, rps.md).
    pub(crate) const CANCEL_REPORT4: TxKind = TxKind(0x08);
    // TRN_NEWMREPOORDER: the payload layout is not recovered (I), so no constant is fabricated.
    /// TRN_NEWSTOPORDER (O payload prefix 0x14).
    pub(crate) const NEW_STOP_ORDER: TxKind = TxKind(0x14);
    /// TRN_NEWORDER (0x01) with the cond fields appended (O).
    pub(crate) const NEW_COND_ORDER: TxKind = TxKind(0x01);
    /// TRN_CANCELSTOPORDER (O payload 17 <packed L id>).
    pub(crate) const CANCEL_STOP_ORDER: TxKind = TxKind(0x17);
}

/// The local transaction number source: the DLL assigns the numbers itself
/// (docs/protocol/orders.md), so an unknown outcome still has one.
static TRANSACTION_SEQ: AtomicU64 = AtomicU64::new(0);

/// Allocates the next local transaction number.
pub(crate) fn next_local_id() -> u64 {
    TRANSACTION_SEQ.fetch_add(1, Ordering::Relaxed) + 1
}

fn outcome_unknown(id: u64, cause: Error) -> Error {
    Error::OutcomeUnknown {
        local_id: LocalTransactionId(id),
        cause: Box::new(cause),
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Conn<S> {
    /// Sends one RQ_TRANSACT and parses its direct reply frame. A failure after the frame was
    /// written (and every invalid or empty reply) is [`Error::OutcomeUnknown`]; errors before
    /// the write are ordinary. The request is never retried.
    ///
    /// A known rejection (a non-zero RSM code) is [`Error::Transaction`]. The Go function
    /// also returns the local number next to such an error; here only the unknown outcome
    /// carries it.
    #[cfg(test)]
    pub(crate) async fn transact(&mut self, kind: TxKind, body: &[u8]) -> Result<TransactionId> {
        self.transact_local(next_local_id(), kind, body).await
    }

    /// [`Conn::transact`] with a local number the caller allocated with [`next_local_id`], so
    /// that a caller which loses the connection task still knows the number of an unknown
    /// outcome.
    pub(crate) async fn transact_local(
        &mut self,
        local: u64,
        kind: TxKind,
        body: &[u8],
    ) -> Result<TransactionId> {
        let mut payload = Vec::with_capacity(1 + body.len());
        payload.push(kind.0);
        payload.extend_from_slice(body);
        let reply = self.transact_exchange(local, &payload).await?;
        let Some((&code, rest)) = reply.split_first() else {
            // The DLL logs "RQ_TRANSACT ... return incorrect buffer" and renders
            // <result success="false"><message>Unknown error</message></result>.
            return Err(outcome_unknown(
                local,
                Error::Protocol("empty RQ_TRANSACT reply".into()),
            ));
        };
        if code != 0 {
            let message = match transaction_error_text(code) {
                Some(m) if !m.is_empty() => m,
                _ => "Unknown error",
            };
            return Err(Error::Transaction {
                code,
                message: message.to_owned(),
            });
        }
        let tid = Reader::new(rest)
            .int32()
            .map_err(|e| outcome_unknown(local, Error::from(e).context("RQ_TRANSACT reply")))?;
        // Go: model.TransactionID(int32): a negative number sign-extends.
        Ok(TransactionId(i64::from(tid) as u64))
    }

    /// `exchange` with the write tracked. The decision table (Go `transactExchange`):
    ///
    /// | step | failure | result |
    /// |---|---|---|
    /// | encode the frame | any | plain error (nothing was written) |
    /// | write | any (I/O, timeout) | `OutcomeUnknown` |
    /// | read | EOF, I/O, CRC, timeout | `OutcomeUnknown`; a timeout before any reply byte queues the late reply for skipping, while a partial frame breaks the connection |
    /// | BYE frame | - | `OutcomeUnknown` (cause: BYE) |
    /// | reply of another kind or type | - | `OutcomeUnknown` (cause: incorrect response) |
    async fn transact_exchange(&mut self, local: u64, payload: &[u8]) -> Result<Vec<u8>> {
        let f = match self.exchange_tracked(RQ_TRANSACT, payload).await {
            Ok(f) => f,
            Err(ExchangeFailure {
                write_attempted: false,
                err,
            }) => return Err(err),
            Err(ExchangeFailure { err, .. }) => return Err(outcome_unknown(local, err)),
        };
        if f.kind() == wire::KIND_BYE {
            return Err(outcome_unknown(
                local,
                Error::Bye {
                    reason: String::new(),
                },
            ));
        }
        if f.kind() != wire::KIND_REPLY || f.typ != RQ_TRANSACT {
            return Err(outcome_unknown(
                local,
                Error::Protocol(format!(
                    "incorrect RQ_TRANSACT response: flags {:#x} type {:#x}",
                    f.flags, f.typ
                )),
            ));
        }
        Ok(f.payload)
    }

    /// Sends RQ_TRNS_IN_PROGRESS (156) and returns the transaction numbers of its reply stream.
    /// The record layout is D-only (L, L, B, G, Z12, B, Z25, B, L, Z15, Z15) and only the first
    /// L is interpreted as the transaction number; the rest is I. The stream ends at the first
    /// failed read, as in the DLL.
    #[cfg(test)]
    pub(crate) async fn transactions_in_progress(&mut self) -> Result<Vec<TransactionId>> {
        let payload = self.request(RQ_TRNS_IN_PROGRESS, &[]).await?;
        let mut r = Reader::new(&payload);
        let mut ids = Vec::new();
        while r.len() > 0 {
            let Ok(number) = r.int32() else { break };
            ids.push(TransactionId(i64::from(number) as u64));
            // Skip the rest of the record; a short body ends the stream (I).
            if skip_record_tail(&mut r).is_err() {
                break;
            }
        }
        Ok(ids)
    }
}

#[cfg(test)]
fn skip_record_tail(r: &mut Reader<'_>) -> std::result::Result<(), wire::Error> {
    r.int32()?;
    r.byte()?;
    r.int64()?;
    r.string_bytes(12)?;
    r.byte()?;
    r.string_bytes(25)?;
    r.byte()?;
    r.int32()?;
    r.string_bytes(15)?;
    r.string_bytes(15)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, DuplexStream, duplex};

    use super::super::testsupport::*;
    use super::*;
    use crate::session::login::Conn;
    use crate::testutil::fixture;
    use crate::wire::{KIND_BYE, KIND_REPLY, Keys, Writer};

    /// Spawns a server that answers each RQ_TRANSACT with `reply` (flags, type, payload) and
    /// returns the requests it saw once the client closes.
    fn serve_reply(
        mut server: DuplexStream,
        reply: Option<(u8, u8, Vec<u8>)>,
    ) -> tokio::task::JoinHandle<Vec<crate::wire::Frame>> {
        tokio::spawn(async move {
            let keys = Keys::default_keys();
            let mut seen = Vec::new();
            while let Some(f) = try_read_client_frame(&keys, &mut server).await {
                seen.push(f);
                if let Some((flags, typ, payload)) = &reply {
                    write_server_frame(&keys, &mut server, *flags, *typ, payload).await;
                }
            }
            seen
        })
    }

    fn conn_with(
        reply: Option<(u8, u8, Vec<u8>)>,
    ) -> (
        Conn<DuplexStream>,
        tokio::task::JoinHandle<Vec<crate::wire::Frame>>,
    ) {
        let (client, server) = duplex(1 << 16);
        let c = Conn::for_test(client, Duration::from_secs(5));
        (c, serve_reply(server, reply))
    }

    /// Review Focus 2: the server takes the RQ_TRANSACT request and closes the connection
    /// without a reply. The result is OutcomeUnknown with the local number, and nothing is
    /// retried.
    #[tokio::test]
    async fn new_order_lost_reply_is_uncertain() {
        let (client, mut server) = duplex(1 << 16);
        let mut c = Conn::for_test(client, Duration::from_secs(5));
        let srv = tokio::spawn(async move {
            let keys = Keys::default_keys();
            let f = read_client_frame(&keys, &mut server).await;
            drop(server); // close without a reply
            f
        });
        let err = c.transact(TxKind::NEW_ORDER, &[0x00]).await.unwrap_err();
        let Error::OutcomeUnknown { local_id, cause } = &err else {
            panic!("err = {err}, want OutcomeUnknown");
        };
        assert_ne!(local_id.0, 0, "want a non-zero local number");
        assert!(
            matches!(**cause, Error::Eof | Error::UnexpectedEof),
            "{cause}"
        );
        assert!(err.to_string().starts_with(&format!(
            "transaq: transaction {} outcome is unknown: ",
            local_id.0
        )));
        let f = srv.await.unwrap();
        assert_eq!((f.typ, f.payload.as_slice()), (RQ_TRANSACT, &[1u8, 0][..]));
        // The conn is not retried: the stream is dead, a second transaction fails the same way
        // and is a new number.
        assert_eq!(c.last_seq(), 1);
    }

    /// The O payload 00 10 00 10 yields transactionid 1 (the first packed-L after the RSM_OK
    /// code).
    #[tokio::test]
    async fn transact_success() {
        let (mut c, srv) = conn_with(Some((
            KIND_REPLY | crate::wire::FLAG_PLAIN,
            RQ_TRANSACT,
            hex::decode("00100010").unwrap(),
        )));
        let id = c.transact(TxKind::NEW_ORDER, &[]).await.unwrap();
        assert_eq!(id, TransactionId(1));
        c.close().await.unwrap();
        assert_eq!(srv.await.unwrap().len(), 1);
    }

    /// The success, error and empty replies of the DLL fixtures.
    #[tokio::test]
    async fn transact_fixture_replies() {
        let ok = fixture("records/testdata/transact-success-reply.hex");
        let (mut c, _srv) = conn_with(Some((KIND_REPLY, RQ_TRANSACT, ok)));
        assert_eq!(
            c.transact(TxKind::NEW_ORDER, &[]).await.unwrap(),
            TransactionId(1)
        );
        let bad = fixture("records/testdata/transact-error-reply.hex");
        let (mut c, _srv) = conn_with(Some((KIND_REPLY, RQ_TRANSACT, bad)));
        assert!(matches!(
            c.transact(TxKind::NEW_ORDER, &[]).await,
            Err(Error::Transaction { code: 1, .. })
        ));
        let empty = fixture("records/testdata/transact-empty-reply.hex");
        assert!(empty.is_empty());
        let (mut c, _srv) = conn_with(Some((KIND_REPLY, RQ_TRANSACT, empty)));
        assert!(matches!(
            c.transact(TxKind::NEW_ORDER, &[]).await,
            Err(Error::OutcomeUnknown { .. })
        ));
    }

    /// RSM code 1 is the DLL text "Клиент не допущен к торгам."; the outcome is known
    /// (rejected), not unknown. Codes outside the recovered table render as Unknown error.
    #[tokio::test]
    async fn transact_server_error() {
        let (mut c, _srv) = conn_with(Some((KIND_REPLY, RQ_TRANSACT, vec![1])));
        let err = c.transact(TxKind::NEW_ORDER, &[]).await.unwrap_err();
        match &err {
            Error::Transaction { code, message } => {
                assert_eq!(
                    (*code, message.as_str()),
                    (1, "Клиент не допущен к торгам.")
                );
            }
            e => panic!("err = {e}, want the RSM code 1 rejection"),
        }
        assert_eq!(
            err.to_string(),
            "transaq: transaction rejected (RSM code 1): Клиент не допущен к торгам."
        );
        let (mut c, _srv) = conn_with(Some((KIND_REPLY, RQ_TRANSACT, vec![99])));
        match c.transact(TxKind::NEW_ORDER, &[]).await.unwrap_err() {
            Error::Transaction { code: 99, message } => assert_eq!(message, "Unknown error"),
            e => panic!("{e}"),
        }
    }

    /// An empty reply is an unknown outcome (never success).
    #[tokio::test]
    async fn transact_empty_reply() {
        let (mut c, _srv) = conn_with(Some((KIND_REPLY, RQ_TRANSACT, Vec::new())));
        let err = c.transact(TxKind::NEW_ORDER, &[]).await.unwrap_err();
        let Error::OutcomeUnknown { cause, .. } = &err else {
            panic!("{err}");
        };
        assert_eq!(cause.to_string(), "empty RQ_TRANSACT reply");
    }

    /// A success reply too short for the transaction number is an unknown outcome.
    #[tokio::test]
    async fn transact_short_success_reply() {
        let (mut c, _srv) = conn_with(Some((KIND_REPLY, RQ_TRANSACT, vec![0])));
        let err = c.transact(TxKind::NEW_ORDER, &[]).await.unwrap_err();
        let Error::OutcomeUnknown { cause, .. } = &err else {
            panic!("{err}");
        };
        assert_eq!(cause.to_string(), "RQ_TRANSACT reply: wire: short buffer");
    }

    /// The `transactExchange` decision table: BYE and a reply of another type are unknown
    /// outcomes, the BYE cause is the plain `ErrBye` text.
    #[tokio::test]
    async fn transact_bye_and_wrong_type_are_uncertain() {
        let (mut c, _srv) = conn_with(Some((KIND_BYE, RQ_TRANSACT, vec![1, 2])));
        let err = c.transact(TxKind::NEW_ORDER, &[]).await.unwrap_err();
        let Error::OutcomeUnknown { cause, .. } = &err else {
            panic!("{err}");
        };
        assert_eq!(
            cause.to_string(),
            "transaq: connection closed by server (BYE)"
        );

        let (mut c, _srv) = conn_with(Some((KIND_REPLY, 5, vec![0, 0x10, 0, 0x10])));
        let err = c.transact(TxKind::NEW_ORDER, &[]).await.unwrap_err();
        let Error::OutcomeUnknown { cause, .. } = &err else {
            panic!("{err}");
        };
        assert_eq!(
            cause.to_string(),
            "incorrect RQ_TRANSACT response: flags 0x2 type 0x5"
        );
    }

    /// A reply that never comes: unknown outcome (timeout), the request is written once and
    /// the late reply is skipped by the next request on the same connection.
    #[tokio::test]
    async fn transact_timeout_is_uncertain_and_late_reply_skipped() {
        let (client, mut server) = duplex(1 << 16);
        let mut c = Conn::for_test(client, Duration::from_millis(40));
        let err = c.transact(TxKind::NEW_ORDER, &[0]).await.unwrap_err();
        let Error::OutcomeUnknown { cause, .. } = &err else {
            panic!("{err}");
        };
        assert!(matches!(**cause, Error::Timeout), "{cause}");
        let keys = Keys::default_keys();
        let f = read_client_frame(&keys, &mut server).await;
        assert_eq!(f.typ, RQ_TRANSACT);
        // The late transaction reply arrives, then the answer of the next request.
        write_server_frame(
            &keys,
            &mut server,
            KIND_REPLY,
            RQ_TRANSACT,
            &[0, 0x10, 0, 0x10],
        )
        .await;
        write_server_frame(&keys, &mut server, KIND_REPLY, 50, &[7]).await;
        c.set_request_timeout(Duration::from_secs(5));
        assert_eq!(c.request(50, &[]).await.unwrap(), [7]);
    }

    /// A failed write (the peer is gone) may still have reached the server: unknown outcome.
    #[tokio::test]
    async fn transact_write_failure_is_uncertain() {
        let (client, server) = duplex(1 << 16);
        drop(server);
        let mut c = Conn::for_test(client, Duration::from_secs(1));
        let err = c.transact(TxKind::NEW_ORDER, &[0]).await.unwrap_err();
        let Error::OutcomeUnknown { cause, .. } = &err else {
            panic!("{err}");
        };
        assert!(cause.is_transport(), "{cause}");
    }

    /// An encode failure happens before anything is written: an ordinary error, not an unknown
    /// outcome, and no frame leaves the process.
    #[tokio::test]
    async fn transact_encode_failure_is_plain() {
        let (client, mut server) = duplex(1 << 16);
        let mut c = Conn::for_test(client, Duration::from_secs(1));
        let err = c
            .transact(TxKind::NEW_ORDER, &vec![0u8; crate::wire::MAX_PAYLOAD])
            .await
            .unwrap_err();
        assert!(matches!(err, Error::TooLarge), "{err}");
        c.close().await.unwrap();
        let mut rest = Vec::new();
        server.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty(), "no frame may be written");
    }

    /// The local numbers are unique and increasing across transactions.
    #[tokio::test]
    async fn transact_ids_are_distinct() {
        let (client, server) = duplex(1 << 16);
        let mut c = Conn::for_test(client, Duration::from_millis(20));
        let a = c.transact(TxKind::NEW_ORDER, &[]).await.unwrap_err();
        let b = c.transact(TxKind::NEW_ORDER, &[]).await.unwrap_err();
        let id = |e: &Error| match e {
            Error::OutcomeUnknown { local_id, .. } => local_id.0,
            e => panic!("{e}"),
        };
        assert!(id(&b) > id(&a));
        drop(server);
    }

    #[test]
    fn tx_kind_constants() {
        assert_eq!(
            [
                TxKind::NEW_ORDER.0,
                TxKind::CANCEL_ORDER.0,
                TxKind::MOVE_ORDER.0,
                TxKind::NEW_RPS_REPO.0,
                TxKind::NEW_REPO_ORDER.0,
                TxKind::CANCEL_NEG_DEAL.0,
                TxKind::CANCEL_REPORT4.0,
                TxKind::NEW_STOP_ORDER.0,
                TxKind::NEW_COND_ORDER.0,
                TxKind::CANCEL_STOP_ORDER.0,
            ],
            [1, 2, 2, 4, 0x0e, 8, 8, 0x14, 1, 0x17]
        );
        assert_eq!(
            (RQ_TRANSACT, RQ_TRNS_IN_PROGRESS, RQ_ENFORCE_TRN_RELEASE),
            (14, 156, 157)
        );
    }

    /// The 156 reply is a stream of records until the first failed read (D layout:
    /// L,L,B,G,Z12,B,Z25,B,L,Z15,Z15); only the first L (transaction number) is interpreted.
    #[tokio::test]
    async fn transactions_in_progress() {
        let mut w = Writer::new();
        w.int32(7);
        w.int32(0);
        w.byte(0);
        w.int64(0);
        w.string("TESTCLIENT", 12);
        w.byte(0);
        w.string("SBER", 25);
        w.byte(1);
        w.int32(10);
        w.string("", 15);
        w.string("", 15);
        let rec = w.into_bytes();
        // A second record cut short: the stream ends at the first failed read, as in the DLL.
        let mut payload = rec.clone();
        payload.extend_from_slice(&rec);
        payload.push(0x10);
        let (mut c, _srv) = conn_with(Some((KIND_REPLY, RQ_TRNS_IN_PROGRESS, payload)));
        let ids = c.transactions_in_progress().await.unwrap();
        assert_eq!(ids, [TransactionId(7), TransactionId(7), TransactionId(1)]);
        let (mut c, _srv) = conn_with(Some((KIND_REPLY, RQ_TRNS_IN_PROGRESS, rec)));
        assert_eq!(
            c.transactions_in_progress().await.unwrap(),
            [TransactionId(7)]
        );
        let (mut c, _srv) = conn_with(Some((KIND_REPLY, RQ_TRNS_IN_PROGRESS, vec![])));
        assert!(c.transactions_in_progress().await.unwrap().is_empty());
    }
}
