//! Port of `native/client_stoporders.go`: newstoporder, newcondorder and cancelstoporder.

use super::orders::{invalid, is_side, price_field, quantity_field};
use super::{Client, PendingTransaction};
use crate::model::{
    LocalTransactionId, NewCondOrder, NewStopOrder, Symbol, TransactionId, go_quote,
};
use crate::session::TxKind;
use crate::wire::Writer;
use crate::{Error, Result};

/// The scaled wire form of the stop order legs.
#[derive(Default)]
struct StopOrderLegs {
    sl_activation: i32,
    sl_order_price: i32,
    sl_quantity: i32,
    tp_activation: i32,
    tp_quantity: i32,
    has_sl: bool,
    has_tp: bool,
}

/// Builds the O newstoporder RQ_TRANSACT body. The RE-3 probes (capture 2026-11-05, no live
/// trading) pin the leg-dependent flags and size:
///
/// - SL only: flags 00 01, 27-byte payload (SL block + three reserved zeros);
/// - TP only: flags 03 10, 26-byte payload (TP block only);
/// - both:    flags 03 11, 35-byte payload (SL block + two zeros + TP block).
///
/// The flags do not depend on validafter/validbefore (O).
fn stop_order_payload(
    sec_id: u16,
    board: u16,
    client_id: i64,
    side: u8,
    legs: &StopOrderLegs,
) -> Vec<u8> {
    let (flag_a, flag_b) = match (legs.has_sl, legs.has_tp) {
        (true, false) => (0x00, 0x01),
        (false, true) => (0x03, 0x10),
        _ => (0x03, 0x11),
    };
    let mut w = Writer::new();
    // The kind byte (0x14) is prepended by the transaction layer: the body starts with the two
    // flag bytes at payload offsets 1-2.
    w.byte(0);
    w.byte(0);
    w.uint16(sec_id);
    w.uint16(board);
    w.int64(client_id);
    w.byte(side);
    w.byte(flag_a);
    w.byte(flag_b);
    w.raw(&[0; 4]);
    if legs.has_sl {
        w.int32(legs.sl_activation);
        w.int32(legs.sl_order_price);
        w.int32(legs.sl_quantity);
        w.raw(if legs.has_tp { &[0; 2] } else { &[0; 3] });
    }
    if legs.has_tp {
        w.int32(legs.tp_activation);
        w.byte(0);
        w.byte(0);
        w.int32(legs.tp_quantity);
        w.raw(&[0; 3]);
    }
    w.into_bytes()
}

/// Maps the newcondorder `cond_type` to payload byte 16 (O: Bid=0x01, BidOrLast=0x02,
/// AskOrLast=0x04; Last is rejected by the DLL, Time needs another value type, I).
fn cond_type_byte(cond_type: &str) -> Result<u8> {
    match cond_type {
        "Bid" => Ok(0x01),
        "BidOrLast" => Ok(0x02),
        "AskOrLast" => Ok(0x04),
        "Time" => Err(Error::Unsupported(
            "transaq: cond_type Time needs a time value, not recovered (I)".into(),
        )),
        _ => Err(invalid("Incorrect condition type.")),
    }
}

impl Client {
    /// Sends cancelstoporder: the O payload is `17` followed by the packed L transactionid
    /// (`17 10` for id 1). The returned [`PendingTransaction`] preserves an unread outcome if
    /// its future is dropped.
    pub fn cancel_stop_order(&self, transaction_id: TransactionId) -> PendingTransaction<()> {
        self.pending_transaction(|c, local_id| async move {
            c.send_cancel_stop_order(transaction_id, local_id).await
        })
    }

    async fn send_cancel_stop_order(
        &self,
        transaction_id: TransactionId,
        local_id: LocalTransactionId,
    ) -> Result<()> {
        let mut w = Writer::new();
        w.int32(transaction_id.0 as i32);
        self.inner
            .conn
            .transact_observed(
                local_id,
                TxKind::CANCEL_STOP_ORDER,
                w.into_bytes(),
                self.transaction_outcome_sink(local_id),
            )
            .await
            .map(drop)
    }

    /// Resolves the identity and the price scale of a stop or conditional order, with the Go
    /// error order: unknown security, unknown client, pit decimals not loaded.
    fn stop_parts(
        &self,
        symbol: &Symbol,
        client: &str,
        union: &str,
    ) -> Result<(u16, u16, i64, u8)> {
        let r = self.resolve(symbol, client, union)?;
        let Some(client_id) = r.client_id else {
            return Err(Error::InvalidArgument(format!(
                "transaq: unknown client {}",
                go_quote(client)
            )));
        };
        let Some(decimals) = r.decimals else {
            return Err(Error::InvalidArgument(format!(
                "transaq: pit decimals for {symbol} are not loaded (I)"
            )));
        };
        Ok((r.sec_id, r.board, client_id, decimals))
    }

    /// Sends newstoporder (O payload offsets, RE-3). Prices are rescaled to the pit decimals
    /// like the DLL; either leg may be absent but not both. `linked_order_no` and `broker_ref`
    /// are not encoded and fail with [`Error::Unsupported`]. The returned [`PendingTransaction`]
    /// preserves an unread outcome if its future is dropped.
    pub fn new_stop_order(&self, order: NewStopOrder) -> PendingTransaction<TransactionId> {
        self.pending_transaction(|c, local_id| async move {
            c.send_new_stop_order(order, local_id).await
        })
    }

    async fn send_new_stop_order(
        &self,
        order: NewStopOrder,
        local_id: LocalTransactionId,
    ) -> Result<TransactionId> {
        if !is_side(order.buy_sell) {
            return Err(invalid("Buisell can be only 'B' or 'S'."));
        }
        if order.stop_loss.is_none() && order.take_profit.is_none() {
            return Err(invalid("Cannot find stop-loss activation price."));
        }
        if order.linked_order_no != 0 || !order.broker_ref.is_empty() {
            return Err(Error::Unsupported(
                "transaq: newstoporder linkedorderno/brokerref are not encoded (I)".into(),
            ));
        }
        let (sec_id, board, client_id, decimals) =
            self.stop_parts(&order.symbol, &order.client, &order.union)?;
        let mut legs = StopOrderLegs::default();
        if let Some(sl) = &order.stop_loss {
            if sl.quantity <= 0 {
                return Err(invalid("Cannot find stop-loss quantity."));
            }
            legs.has_sl = true;
            legs.sl_activation =
                price_field(sl.activation_price, decimals, "stop-loss activation price")?;
            legs.sl_order_price = price_field(sl.order_price, decimals, "stop-loss order price")?;
            legs.sl_quantity = quantity_field(sl.quantity, "stop-loss quantity")?;
        }
        if let Some(tp) = &order.take_profit {
            legs.has_tp = true;
            legs.tp_activation = price_field(
                tp.activation_price,
                decimals,
                "take-profit activation price",
            )?;
            legs.tp_quantity = quantity_field(tp.quantity, "take-profit quantity")?;
        }
        let body = stop_order_payload(sec_id, board, client_id, order.buy_sell, &legs);
        self.inner
            .conn
            .transact_observed(
                local_id,
                TxKind::NEW_STOP_ORDER,
                body,
                self.transaction_outcome_sink(local_id),
            )
            .await
    }

    /// Sends newcondorder: the base TRN_NEWORDER type 0x01 with the cond fields appended. The
    /// condition type is payload byte 16 (O, RE-3); `cond_value` is a price-like value (the
    /// `Time` condition needs a time value and fails with [`Error::Unsupported`], I). The
    /// returned [`PendingTransaction`] preserves an unread outcome if its future is dropped.
    pub fn new_cond_order(&self, order: NewCondOrder) -> PendingTransaction<TransactionId> {
        self.pending_transaction(|c, local_id| async move {
            c.send_new_cond_order(order, local_id).await
        })
    }

    async fn send_new_cond_order(
        &self,
        order: NewCondOrder,
        local_id: LocalTransactionId,
    ) -> Result<TransactionId> {
        if !is_side(order.buy_sell) {
            return Err(invalid("Buisell can be only 'B' or 'S'."));
        }
        if order.cond_type.is_empty() {
            return Err(invalid("You have to specify condition type."));
        }
        let cond_byte = cond_type_byte(&order.cond_type)?;
        let Some(valid_after) = order.valid_after else {
            return Err(invalid("Cannot find validafter param."));
        };
        let Some(valid_before) = order.valid_before else {
            return Err(invalid("Cannot find validbefore param."));
        };
        if !order.broker_ref.is_empty() {
            return Err(Error::Unsupported(
                "transaq: newcondorder brokerref is not encoded (I)".into(),
            ));
        }
        let (sec_id, board, client_id, decimals) =
            self.stop_parts(&order.symbol, &order.client, &order.union)?;
        let price = price_field(order.price, decimals, "newcondorder price")?;
        let quantity = quantity_field(order.quantity, "newcondorder quantity")?;
        let cond_value = price_field(order.cond_value, decimals, "newcondorder condvalue")?;
        let mut w = Writer::new();
        // The kind byte (0x01) is prepended by the transaction layer; the body starts with the
        // flag byte at payload offset 1.
        w.byte(0);
        w.uint16(sec_id);
        w.uint16(board);
        w.int64(client_id);
        w.byte(order.buy_sell);
        w.byte(0);
        w.int32(price);
        w.int32(quantity);
        w.byte(0);
        w.byte(cond_byte);
        w.int32(cond_value);
        w.int32(valid_after.unix_seconds() as i32);
        w.int32(valid_before.unix_seconds() as i32);
        w.raw(&[0; 9]);
        self.inner
            .conn
            .transact_observed(
                local_id,
                TxKind::NEW_COND_ORDER,
                w.into_bytes(),
                self.transaction_outcome_sink(local_id),
            )
            .await
    }
}
