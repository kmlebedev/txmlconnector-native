//! Port of `native/client_subscribe.go`: the feed subscriptions.

use std::collections::HashMap;

use super::Client;
use crate::model::Symbol;
use crate::records::{self, SecSpec};
use crate::session::{SUB_ALL_TRADES, SUB_QUOTATIONS, SUB_QUOTES, SubscribeItem};
use crate::{Error, Result};

/// The feed selection of the DLL's subscribe/unsubscribe command: the same security may be in
/// several feeds (the RQ_SUBSCRIBE mask is their OR).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Subscription {
    /// The `<alltrades>` feed.
    pub all_trades: Vec<Symbol>,
    /// The `<quotations>` feed.
    pub quotations: Vec<Symbol>,
    /// The `<quotes>` order book feed.
    pub quotes: Vec<Symbol>,
}

impl Subscription {
    /// An empty selection; fill the public fields.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Client {
    /// Adds the feeds of the subscription to the session.
    pub async fn subscribe(&self, sub: &Subscription) -> Result<()> {
        self.change_subscription(sub, true).await
    }

    /// Removes the feeds of the subscription from the session.
    pub async fn unsubscribe(&self, sub: &Subscription) -> Result<()> {
        self.change_subscription(sub, false).await
    }

    /// Adds `symbols` to the `<alltrades>` feed (a wrapper over [`Client::subscribe`]).
    pub async fn subscribe_all_trades(&self, symbols: &[Symbol]) -> Result<()> {
        let mut sub = Subscription::new();
        sub.all_trades = symbols.to_vec();
        self.subscribe(&sub).await
    }

    /// Removes `symbols` from the `<alltrades>` feed.
    pub async fn unsubscribe_all_trades(&self, symbols: &[Symbol]) -> Result<()> {
        let mut sub = Subscription::new();
        sub.all_trades = symbols.to_vec();
        self.unsubscribe(&sub).await
    }

    /// Sends the full new mask of every touched security, as the DLL does. Subscriptions are
    /// kept per stable [`Symbol`], so they survive a reconnect that changes the session-local
    /// secids; the ids are resolved on every send.
    async fn change_subscription(&self, sub: &Subscription, on: bool) -> Result<()> {
        let (items, next, spec_ids) = {
            let s = self.lock();
            let mut next: HashMap<Symbol, u8> = HashMap::new();
            let mut apply = |symbols: &[Symbol], bit: u8| {
                for sym in symbols {
                    let mut mask = next
                        .get(sym)
                        .copied()
                        .unwrap_or_else(|| s.subs.get(sym).copied().unwrap_or(0));
                    if on {
                        mask |= bit;
                    } else {
                        mask &= !bit;
                    }
                    next.insert(sym.clone(), mask);
                }
            };
            apply(&sub.all_trades, SUB_ALL_TRADES);
            apply(&sub.quotations, SUB_QUOTATIONS);
            apply(&sub.quotes, SUB_QUOTES);
            if s.recovering {
                return Err(Error::InvalidArgument(
                    "transaq: connection is being recovered".into(),
                ));
            }
            let Some(catalog) = s.catalog.as_ref() else {
                return Err(Error::InvalidArgument(
                    "transaq: client is not connected".into(),
                ));
            };
            let mut items = Vec::with_capacity(next.len());
            for (sym, &mask) in &next {
                let Some((sec, board)) = catalog.lookup(&sym.board, &sym.sec_code) else {
                    return Err(Error::InvalidArgument(format!("unknown security {sym}")));
                };
                items.push(SubscribeItem {
                    sec_id: sec.sec_id,
                    board: board.num,
                    mask,
                });
            }
            // The order is fixed (not the map order): by secid, then board.
            items.sort_by_key(|i| (i.sec_id, i.board));
            let spec_ids: Vec<u16> = if on {
                items
                    .iter()
                    .filter(|i| i.mask != 0)
                    .map(|i| i.sec_id)
                    .collect()
            } else {
                Vec::new()
            };
            (items, next, spec_ids)
        };
        self.inner.conn.subscribe(items).await?;
        // The subscription state is updated first: a failed best-effort spec refresh must not
        // leave the client thinking the subscribe did not happen.
        {
            let mut s = self.lock();
            for (sym, mask) in next {
                if mask == 0 {
                    s.subs.remove(&sym);
                } else {
                    s.subs.insert(sym, mask);
                }
            }
        }
        if on {
            // Like the DLL, RQ_SEC_SPEC is requested only after a successful subscribe (never
            // on unsubscribe), in the reverse order of the symbols. The cache refresh is
            // best-effort: the DLL does not fail the subscribe when the spec lookup fails,
            // and neither do we.
            let mut ids = spec_ids;
            ids.reverse();
            let _ = self.load_sec_specs(ids).await;
        }
        Ok(())
    }

    /// Requests the securities' specifications (RQ_SEC_SPEC) and caches them by secid.
    pub(crate) async fn load_sec_specs(&self, ids: Vec<u16>) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let payload = self.inner.conn.sec_spec(ids).await?;
        let specs: Vec<SecSpec> = records::parse_sec_spec(&payload).map_err(super::rec_err)?;
        let mut s = self.lock();
        for spec in specs {
            s.sec_specs.insert(spec.sec_id, spec);
        }
        Ok(())
    }
}
