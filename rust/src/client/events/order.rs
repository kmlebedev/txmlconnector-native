//! Port of `events_order.go` and the order store of `client_orders.go`.

use super::super::State;
use crate::Result;
use crate::model::{Event, Order};
use crate::records::{self, OrderNew};

impl State {
    /// Fills the catalog identity of a parsed order and the client/union of its numeric client
    /// id: the DLL renders them from its client store, not from the record string (O: mutating
    /// the Z12 client string leaves `<client>` unchanged; the live cancelled order shows the
    /// account's union).
    fn build_order_event(&self, parsed: &OrderNew) -> Order {
        let mut order = parsed.order.clone();
        if let Some((client, union)) = self.accounts.client_by_id(parsed.client_id) {
            order.client = client.to_owned();
            order.union = union.to_owned();
        }
        if let Some(cat) = self.catalog.as_ref() {
            if let Some(sec) = cat.security(order.sec_id) {
                order.sec_code = sec.sec_code.clone();
            }
            if let Some(board) = cat.board(parsed.board_id) {
                order.board = board.code.clone();
            }
        }
        order
    }

    /// The stored order of a transaction id.
    pub(crate) fn order(&self, transaction_id: u64) -> Option<&Order> {
        self.events.orders.get(&transaction_id)
    }

    /// The stored orders in arrival order (Go `Orders`).
    pub(crate) fn orders(&self) -> Vec<Order> {
        let mut seen = std::collections::HashSet::new();
        self.events
            .order_order
            .iter()
            .filter(|id| seen.insert(**id))
            .filter_map(|id| self.events.orders.get(id).cloned())
            .collect()
    }

    /// Keeps the order for the R_ORD_MODIFY updates.
    fn store_order(&mut self, order: &Order) {
        let id = order.transaction_id.0;
        if !self.events.orders.contains_key(&id) {
            self.events.order_order.push(id);
        }
        self.events.orders.insert(id, order.clone());
    }

    /// Resolves the orders buffered before the R_CLN_NEW record arrived (the order of the load
    /// records is not guaranteed).
    pub(super) fn flush_pending_orders(&mut self, client_id: i64) -> Vec<Event> {
        if self.events.pending_orders.is_empty() {
            return Vec::new();
        }
        let (mine, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.events.pending_orders)
            .into_iter()
            .partition(|p| p.client_id == client_id);
        self.events.pending_orders = kept;
        let mut events = Vec::with_capacity(mine.len());
        for parsed in &mine {
            let order = self.build_order_event(parsed);
            self.store_order(&order);
            events.push(Event::Order(order));
        }
        events
    }

    /// R_ORD_NEW: creates an order. Orders of other numeric clients are dropped; when the
    /// R_CLN_NEW store is not loaded yet the order is buffered.
    pub(super) fn decode_order_new(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let parsed = records::parse_order_new(body).map_err(super::super::rec_err)?;
        if parsed.short {
            // Cancelled/removed/denied/rejected short bodies are skipped safely (I); the
            // status-dependent D branches are not recovered yet.
            return Ok(Vec::new());
        }
        if self.accounts.is_empty() {
            self.events.pending_orders.push(parsed);
            return Ok(Vec::new());
        }
        if self.accounts.client_by_id(parsed.client_id).is_none() {
            // A foreign client: the DLL drops the order silently (O).
            return Ok(Vec::new());
        }
        let order = self.build_order_event(&parsed);
        self.store_order(&order);
        Ok(vec![Event::Order(order)])
    }

    /// R_ORD_MODIFY: updates a stored order and reports the result.
    pub(super) fn decode_order_modify(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let modify = records::parse_order_modify(body).map_err(super::super::rec_err)?;
        if modify.short {
            return Ok(Vec::new());
        }
        // An unknown order: the DLL logs "!!!NOT FOUND!!!" and drops the update (D).
        let Some(order) = self.events.orders.get_mut(&modify.transaction_id) else {
            return Ok(Vec::new());
        };
        modify.apply(order);
        Ok(vec![Event::Order(order.clone())])
    }
}
