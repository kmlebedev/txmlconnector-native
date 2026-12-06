//! Port of `native/client_orders.go`: neworder, cancelorder, moveorder, makeordown and the order
//! store reads. The R_ORD_* decoding lives in `events/order.rs`.

use super::{Client, PendingTransaction};
use crate::model::{
    Decimal, LocalTransactionId, MoveOrder, NewOrder, Order, Symbol, TransactionId, go_quote,
};
use crate::session::TxKind;
use crate::wire::Writer;
use crate::{Error, Result};

/// Converts a scaled integer between decimal scales without float arithmetic (Go
/// `rescaleUnits`). Extra digits are truncated toward zero as in Go; unlike Go (whose
/// multiplication wraps) an overflow is `None`.
pub(super) fn rescale_units(units: i64, from: u8, to: u8) -> Option<i64> {
    let mut units = units;
    let mut from = from;
    while from < to {
        units = units.checked_mul(10)?;
        from += 1;
    }
    while from > to {
        units /= 10;
        from -= 1;
    }
    Some(units)
}

/// Checks that a value fits a 32-bit wire field. Go narrows with `int32(v)`, which can turn
/// an out-of-range price or quantity into another valid-looking order: this client refuses it
/// (a documented deviation).
pub(super) fn wire_i32(v: i64, what: &str) -> Result<i32> {
    i32::try_from(v).map_err(|_| {
        Error::InvalidArgument(format!(
            "transaq: {what} {v} does not fit the 32-bit wire field"
        ))
    })
}

/// A command price rescaled to the pit `decimals` for its 32-bit wire field (extra digits
/// truncated as in Go; an overflow is refused).
pub(super) fn price_field(d: Decimal, decimals: u8, what: &str) -> Result<i32> {
    match rescale_units(d.units, d.scale, decimals) {
        Some(units) => wire_i32(units, what),
        None => Err(Error::InvalidArgument(format!(
            "transaq: {what} {d} does not fit the 32-bit wire field"
        ))),
    }
}

/// The price decimals to rescale a command price to. Without the pit decimals Go sends the
/// units as they are (rescaled to scale 0), which is only the right price for a scale-0 value;
/// any other scale is refused, as stop orders do.
pub(super) fn pit_decimals(decimals: Option<u8>, price: Decimal, symbol: &Symbol) -> Result<u8> {
    match decimals {
        Some(d) => Ok(d),
        None if price.scale == 0 => Ok(0),
        None => Err(Error::InvalidArgument(format!(
            "transaq: pit decimals for {symbol} are not loaded (I)"
        ))),
    }
}

/// A command quantity for its 32-bit wire field: positive and in range.
pub(super) fn quantity_field(q: i64, what: &str) -> Result<i32> {
    if q <= 0 {
        return Err(Error::InvalidArgument(format!(
            "transaq: {what} must be positive, got {q}"
        )));
    }
    wire_i32(q, what)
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
    /// carries the local number and the request is never retried. The returned
    /// [`PendingTransaction`] preserves an unread outcome if its future is dropped.
    ///
    /// Flags without a recovered payload mapping (`unfilled` other than `PutInQueue`,
    /// `by_market`, `use_credit`, `no_split`, `exp_date`, `broker_ref`, `hidden`) are rejected
    /// with [`Error::Unsupported`] instead of being silently dropped.
    pub fn new_order(&self, req: NewOrder) -> PendingTransaction<TransactionId> {
        self.pending_transaction(|c, local_id| async move { c.send_new_order(req, local_id).await })
    }

    async fn send_new_order(
        &self,
        req: NewOrder,
        local_id: LocalTransactionId,
    ) -> Result<TransactionId> {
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
        let decimals = pit_decimals(r.decimals, req.price, &req.symbol)?;
        let price = price_field(req.price, decimals, "neworder price")?;
        let quantity = quantity_field(req.quantity, "neworder quantity")?;
        let mut w = Writer::new();
        w.byte(0);
        w.uint16(r.sec_id);
        w.uint16(r.board);
        w.int64(client_id);
        w.byte(req.buy_sell);
        w.byte(0);
        w.int32(price);
        w.int32(quantity);
        w.raw(&[0; 9]);
        self.inner
            .conn
            .transact_observed(
                local_id,
                TxKind::NEW_ORDER,
                w.into_bytes(),
                self.transaction_outcome_sink(local_id),
            )
            .await
    }

    /// Sends cancelorder (O payload: B01, L transactionid, B00 after the kind byte). The
    /// returned [`PendingTransaction`] preserves an unread outcome if its future is dropped.
    pub fn cancel_order(&self, transaction_id: TransactionId) -> PendingTransaction<()> {
        self.pending_transaction(|c, local_id| async move {
            c.send_cancel_order(transaction_id, local_id).await
        })
    }

    async fn send_cancel_order(
        &self,
        transaction_id: TransactionId,
        local_id: LocalTransactionId,
    ) -> Result<()> {
        let mut w = Writer::new();
        w.byte(1);
        w.int32(transaction_id.0 as i32);
        w.byte(0);
        self.inner
            .conn
            .transact_observed(
                local_id,
                TxKind::CANCEL_ORDER,
                w.into_bytes(),
                self.transaction_outcome_sink(local_id),
            )
            .await
            .map(drop)
    }

    /// Sends moveorder: the S payload is B 01, packed L transactionid, B 00 (fixture
    /// `transact-moveorder-live.hex`: `02 01 41 01 00` for id 20). The price and quantity are
    /// only validated; the valid active-order scenario is I. The returned [`PendingTransaction`]
    /// preserves an unread outcome if its future is dropped.
    pub fn move_order(&self, req: MoveOrder) -> PendingTransaction<()> {
        self.pending_transaction(
            |c, local_id| async move { c.send_move_order(req, local_id).await },
        )
    }

    async fn send_move_order(&self, req: MoveOrder, local_id: LocalTransactionId) -> Result<()> {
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
            .transact_observed(
                local_id,
                TxKind::MOVE_ORDER,
                w.into_bytes(),
                self.transaction_outcome_sink(local_id),
            )
            .await
            .map(drop)
    }

    /// makeordown: RQ_MAKE_COND_OWN (112) for a conditional order of this session. The DLL
    /// checks two fields of its order store before sending; the native check is the
    /// O-consistent equivalent: a known order with a condition that is still watching. A
    /// refusal is [`Error::NotOwnCondOrder`] and nothing is sent.
    pub async fn make_ord_own(&self, transaction_id: TransactionId) -> Result<()> {
        let id = transaction_id.0;
        let eligible = {
            let s = self.lock();
            s.order(id)
                .is_some_and(|o| id > 0 && o.condition != 0 && o.status == 1)
        };
        if !eligible {
            return Err(Error::NotOwnCondOrder);
        }
        self.inner.conn.make_cond_own(id as i32).await
    }

    /// The orders known to the session in arrival order.
    pub fn orders(&self) -> Vec<Order> {
        self.lock().orders()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without pit decimals only a scale-0 price can be sent as is (final review I5).
    #[test]
    fn pit_decimals_unknown() {
        let sym = Symbol::new("TQBR", "SBER");
        assert_eq!(pit_decimals(Some(2), Decimal::new(1, 4), &sym).unwrap(), 2);
        assert_eq!(pit_decimals(None, Decimal::new(100, 0), &sym).unwrap(), 0);
        let err = pit_decimals(None, Decimal::new(10000, 2), &sym).unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
        assert_eq!(
            err.to_string(),
            "transaq: pit decimals for TQBR:SBER are not loaded (I)"
        );
    }

    /// Extra digits are truncated toward zero as in Go; an overflow is refused.
    #[test]
    fn rescale_truncates_and_checks() {
        assert_eq!(rescale_units(100_009, 3, 2), Some(10_000));
        assert_eq!(rescale_units(-100_009, 3, 2), Some(-10_000));
        assert_eq!(rescale_units(i64::MAX, 0, 1), None);
        assert_eq!(
            price_field(Decimal::new(21_474_837, 0), 2, "p")
                .unwrap_err()
                .to_string(),
            "transaq: p 2147483700 does not fit the 32-bit wire field"
        );
        assert_eq!(
            quantity_field(0, "q").unwrap_err().to_string(),
            "transaq: q must be positive, got 0"
        );
    }
}
