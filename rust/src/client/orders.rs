//! Port of `native/client_orders.go`: neworder, cancelorder, moveorder, makeordown and the order
//! store reads. The R_ORD_* decoding lives in `events/order.rs`.

use super::Client;
use crate::model::{Decimal, MoveOrder, NewOrder, Order, Symbol, TransactionId, go_quote};
use crate::session::TxKind;
use crate::wire::Writer;
use crate::{Error, Result};

/// Converts a scaled integer between decimal scales without float arithmetic (Go
/// `rescaleUnits`; multiplication wraps like Go's int64).
pub(super) fn rescale_units(units: i64, from: u8, to: u8) -> i64 {
    let mut units = units;
    let mut from = from;
    while from < to {
        units = units.wrapping_mul(10);
        from += 1;
    }
    while from > to {
        units /= 10;
        from -= 1;
    }
    units
}

/// The scaled form of a command price for a security with `decimals` price digits.
pub(super) fn scale_to(d: Decimal, decimals: u8) -> i64 {
    rescale_units(d.units, d.scale, decimals)
}

/// What a command needs to know about its security and client.
pub(super) struct Resolved {
    pub(super) sec_id: u16,
    pub(super) board: u16,
    /// The numeric client id; `None` when the session has no such client.
    pub(super) client_id: Option<i64>,
    /// The price decimals of the security on the board, when the pit is known.
    pub(super) decimals: Option<u8>,
}

/// `B` or `S` (the DLL accepts nothing else).
pub(super) fn is_side(side: u8) -> bool {
    side == b'B' || side == b'S'
}

pub(super) fn invalid(text: &str) -> Error {
    Error::InvalidArgument(text.to_owned())
}

impl Client {
    /// Resolves the security, the numeric client id and the price scale of a command under the
    /// state lock. A client that is not loaded yet or a detached catalog is
    /// [`Error::NotConnected`], as Go's "client is not connected".
    pub(super) fn resolve(&self, symbol: &Symbol, client: &str, union: &str) -> Result<Resolved> {
        let s = self.lock();
        let Some(catalog) = s.catalog.as_ref() else {
            return Err(Error::NotConnected);
        };
        let Some((sec, board)) = catalog.lookup(&symbol.board, &symbol.sec_code) else {
            return Err(Error::InvalidArgument(format!(
                "transaq: unknown security {symbol}"
            )));
        };
        let decimals = catalog
            .decimals(sec.sec_id, board.num)
            .or_else(|| sec.default_pit().map(|p| p.decimals));
        Ok(Resolved {
            sec_id: sec.sec_id,
            board: board.num,
            client_id: s.accounts.numeric_id(client, union),
            decimals,
        })
    }

    /// Sends neworder like the DLL (O payload): B01, B00, W secid, W board, G client_id, B
    /// buysell, B00, L price, L quantity, 9 zero flag bytes. The price is rescaled to the pit
    /// decimals (a `Decimal` of another scale is never passed as-is). The returned transaction
    /// id comes from the RQ_TRANSACT reply; on an unknown outcome [`Error::OutcomeUnknown`]
    /// carries the local number and the request is never retried.
    ///
    /// Flags without a recovered payload mapping (`unfilled` other than `PutInQueue`,
    /// `by_market`, `use_credit`, `no_split`, `exp_date`, `broker_ref`, `hidden`) are rejected
    /// with [`Error::Unsupported`] instead of being silently dropped.
    pub async fn new_order(&self, req: NewOrder) -> Result<TransactionId> {
        if !is_side(req.buy_sell) {
            return Err(invalid("transaq: neworder buysell must be B or S"));
        }
        if !req.unfilled.is_empty() && req.unfilled != "PutInQueue" {
            return Err(Error::Unsupported(format!(
                "transaq: unfilled {} is not supported (I)",
                go_quote(&req.unfilled)
            )));
        }
        if req.by_market
            || req.use_credit
            || req.no_split
            || req.exp_date.is_some()
            || !req.broker_ref.is_empty()
        {
            return Err(Error::Unsupported(
                "transaq: neworder flags bymarket/usecredit/nosplit/expdate/brokerref are not encoded yet (I)"
                    .into(),
            ));
        }
        if req.hidden != 0 {
            // The DLL hidden flag is not mapped in the payload yet (I): reject it explicitly
            // instead of writing it as part of the zero flag bytes.
            return Err(Error::Unsupported(
                "transaq: neworder hidden is not encoded yet (I)".into(),
            ));
        }
        let r = self.resolve(&req.symbol, &req.client, &req.union)?;
        let Some(client_id) = r.client_id else {
            return Err(Error::InvalidArgument(format!(
                "transaq: unknown client {}",
                go_quote(&req.client)
            )));
        };
        let units = match r.decimals {
            Some(d) => scale_to(req.price, d),
            None => req.price.units,
        };
        let mut w = Writer::new();
        w.byte(0);
        w.uint16(r.sec_id);
        w.uint16(r.board);
        w.int64(client_id);
        w.byte(req.buy_sell);
        w.byte(0);
        w.int32(units as i32);
        w.int32(req.quantity as i32);
        w.raw(&[0; 9]);
        self.inner
            .conn
            .transact(TxKind::NEW_ORDER, w.into_bytes())
            .await
    }

    /// Sends cancelorder (O payload: B01, L transactionid, B00 after the kind byte).
    pub async fn cancel_order(&self, transaction_id: TransactionId) -> Result<()> {
        let mut w = Writer::new();
        w.byte(1);
        w.int32(transaction_id.0 as i32);
        w.byte(0);
        self.inner
            .conn
            .transact(TxKind::CANCEL_ORDER, w.into_bytes())
            .await
            .map(drop)
    }

    /// Sends moveorder: the S payload is B 01, packed L transactionid, B 00 (fixture
    /// `transact-moveorder-live.hex`: `02 01 41 01 00` for id 20). The price and quantity are
    /// only validated; the valid active-order scenario is I.
    pub async fn move_order(&self, req: MoveOrder) -> Result<()> {
        if req.transaction_id.0 == 0 {
            return Err(invalid("Wrong transactionid value."));
        }
        if req.move_flag > 3 {
            return Err(invalid("Wrong moveflag value."));
        }
        if (req.move_flag == 1 || req.move_flag == 2) && req.quantity == 0 {
            return Err(invalid("Cannot find quantity."));
        }
        let mut w = Writer::new();
        w.byte(1);
        w.int32(req.transaction_id.0 as i32);
        w.byte(0);
        self.inner
            .conn
            .transact(TxKind::MOVE_ORDER, w.into_bytes())
            .await
            .map(drop)
    }

    /// makeordown: RQ_MAKE_COND_OWN (112) for a conditional order of this session. The DLL
    /// checks two fields of its order store before sending; the native check is the
    /// O-consistent equivalent: a known order with a condition that is still watching. A
    /// refusal is [`Error::NotOwnCondOrder`] and nothing is sent.
    pub async fn make_ord_own(&self, transaction_id: u64) -> Result<()> {
        let eligible = {
            let s = self.lock();
            s.order(transaction_id)
                .is_some_and(|o| transaction_id > 0 && o.condition != 0 && o.status == 1)
        };
        if !eligible {
            return Err(Error::NotOwnCondOrder);
        }
        self.inner.conn.make_cond_own(transaction_id as i32).await
    }

    /// The orders known to the session in arrival order.
    pub fn orders(&self) -> Vec<Order> {
        self.lock().orders()
    }
}
