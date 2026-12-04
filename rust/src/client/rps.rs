//! Port of `native/client_rps.go`: RPS/REPO orders and their cancellations.
//!
//! O payload builders (rps.md). The repository term/rate/value/discount bytes after the base
//! fields are the oracle constants: their exact offsets and meaning are I, so no invented fields
//! are encoded.

use super::Client;
use super::orders::{invalid, is_side, pit_decimals, price_field, quantity_field, wire_i32};
use crate::model::{Decimal, NewRPSOrder, NewRepoOrder, Symbol, TransactionId};
use crate::session::TxKind;
use crate::wire::Writer;
use crate::{Error, Result};

/// B secid/board, G client, B buysell, B flag, 11 zeros, L price, L quantity, 5 zero tail (the
/// 30-byte O payload).
fn rps_order_payload(
    sec_id: u16,
    board: u16,
    client_id: i64,
    side: u8,
    price: i32,
    quantity: i32,
) -> Vec<u8> {
    let mut w = Writer::new();
    w.uint16(sec_id);
    w.uint16(board);
    w.int64(client_id);
    w.byte(side);
    w.byte(0);
    w.raw(&[0; 11]);
    w.int32(price);
    w.int32(quantity);
    w.raw(&[0; 5]);
    w.into_bytes()
}

/// The fields of the 39-byte O repo payload, already checked against their 32-bit wire fields.
struct RepoFields {
    sec_id: u16,
    board: u16,
    client_id: i64,
    side: u8,
    price: i32,
    quantity: i32,
    repo_term: i32,
    repo_rate: i32,
    start_disc: i32,
    lower_disc: i32,
    upper_disc: i32,
    block: u8,
}

fn repo_order_payload(f: &RepoFields) -> Vec<u8> {
    let mut w = Writer::new();
    w.uint16(f.sec_id);
    w.uint16(f.board);
    w.int64(f.client_id);
    w.byte(f.side);
    w.byte(0);
    w.raw(&[0; 11]);
    w.int32(f.repo_term);
    w.byte(0);
    w.byte(0);
    w.int32(f.repo_rate);
    w.int32(f.price);
    w.int32(f.quantity);
    w.int32(f.start_disc);
    w.int32(f.lower_disc);
    w.int32(f.upper_disc);
    w.byte(f.block);
    w.raw(&[0; 2]);
    w.into_bytes()
}

impl Client {
    /// The security, board, numeric client id and price decimals of an RPS/REPO command. An
    /// unknown client is the DLL text "Wrong client specifited."; missing decimals mean scale 0
    /// for a scale-0 price and are refused for any other (see `pit_decimals`).
    fn rps_parts(
        &self,
        symbol: &Symbol,
        client: &str,
        union: &str,
        price: Decimal,
    ) -> Result<(u16, u16, i64, u8)> {
        let r = self.resolve(symbol, client, union)?;
        let Some(client_id) = r.client_id else {
            return Err(invalid("Wrong client specifited."));
        };
        let decimals = pit_decimals(r.decimals, price, symbol)?;
        Ok((r.sec_id, r.board, client_id, decimals))
    }

    /// Sends newrpsorder (TRN_NEWRPSREPO 0x04) with the O base payload.
    pub async fn new_rps_order(&self, order: NewRPSOrder) -> Result<TransactionId> {
        if !is_side(order.buy_sell) {
            return Err(invalid("Buisell can be only 'B' or 'S'."));
        }
        let (sec_id, board, client_id, decimals) =
            self.rps_parts(&order.symbol, &order.client, &order.union, order.price)?;
        let price = price_field(order.price, decimals, "newrpsorder price")?;
        let quantity = quantity_field(order.quantity, "newrpsorder quantity")?;
        let body = rps_order_payload(sec_id, board, client_id, order.buy_sell, price, quantity);
        self.inner.conn.transact(TxKind::NEW_RPS_REPO, body).await
    }

    /// Sends newrepoorder (TRN_NEWREPOORDER 0x0e) with the O payload. A zero start/lower/upper
    /// discount defaults to 1.00 and a zero block flag to `N` (the O-sample constants).
    pub async fn new_repo_order(&self, order: NewRepoOrder) -> Result<TransactionId> {
        if !is_side(order.buy_sell) {
            return Err(invalid("Buisell can be only 'B' or 'S'."));
        }
        let (sec_id, board, client_id, decimals) =
            self.rps_parts(&order.symbol, &order.client, &order.union, order.price)?;
        let one = Decimal::new(100, 2);
        let or_one = |d: Decimal| if d == Decimal::default() { one } else { d };
        let fields = RepoFields {
            sec_id,
            board,
            client_id,
            side: order.buy_sell,
            price: price_field(order.price, decimals, "newrepoorder price")?,
            quantity: quantity_field(order.quantity, "newrepoorder quantity")?,
            repo_term: wire_i32(order.repo_term, "newrepoorder repoterm")?,
            repo_rate: price_field(order.repo_rate, 2, "newrepoorder reporate")?,
            start_disc: price_field(or_one(order.start_disc), 2, "newrepoorder startdisc")?,
            lower_disc: price_field(or_one(order.lower_disc), 2, "newrepoorder lowerdisc")?,
            upper_disc: price_field(or_one(order.upper_disc), 2, "newrepoorder upperdisc")?,
            block: if order.block == 0 { b'N' } else { order.block },
        };
        self.inner
            .conn
            .transact(TxKind::NEW_REPO_ORDER, repo_order_payload(&fields))
            .await
    }

    /// Sends cancelnegdeal: TRN code 0x08 plus the packed L transaction id (the O payload is
    /// `08 10` for id 1).
    pub async fn cancel_neg_deal(&self, transaction_id: TransactionId) -> Result<TransactionId> {
        self.cancel_rps(TxKind::CANCEL_NEG_DEAL, transaction_id.0 as i64)
            .await
    }

    /// Sends cancelreport4: the O payload is identical to cancelnegdeal (rps.md; the exact TRN
    /// code difference is I).
    pub async fn cancel_report(&self, report_id: i64) -> Result<TransactionId> {
        self.cancel_rps(TxKind::CANCEL_REPORT4, report_id).await
    }

    async fn cancel_rps(&self, kind: TxKind, id: i64) -> Result<TransactionId> {
        let mut w = Writer::new();
        w.int32(id as i32);
        self.inner.conn.transact(kind, w.into_bytes()).await
    }

    /// newmrepoorder: the payload layout is not recovered (I, rps.md), so this always fails
    /// with [`Error::Unsupported`] and sends nothing.
    pub async fn new_mrepo_order(&self, order: NewRepoOrder) -> Result<TransactionId> {
        let _ = order;
        Err(Error::Unsupported(
            "newmrepoorder payload layout is not recovered (I)".into(),
        ))
    }

    /// newreport4: the payload layout is not recovered (I, rps.md), so this always fails with
    /// [`Error::Unsupported`] and sends nothing. The argument is the `ustrade_leg` text of
    /// the command (the DLL newreport4 takes no report id).
    pub async fn new_report(&self, leg: &str) -> Result<TransactionId> {
        let _ = leg;
        Err(Error::Unsupported(
            "newreport4 payload layout is not recovered (I)".into(),
        ))
    }
}
