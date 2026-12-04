//! Port of `native/client_positions.go`: `get_forts_positions` and `get_client_limits`.

use super::{Client, rec_err};
use crate::model::{ClientLimits, Decimal, FortsMoney, FortsPosition, go_quote};
use crate::records::{parse_client_holdings, parse_client_limits};
use crate::session::RQ_CLIENT_HOLDINGS;
use crate::{Error, Result};

impl Client {
    /// Runs get_forts_positions: the FORTS positions and money come in the RQ_CLIENT_HOLDINGS
    /// (42) direct reply, not through RQ_MAIN (O). The money is always present on success
    /// (the DLL renders it even for no positions); a client the session does not know fails
    /// before any request.
    pub async fn get_forts_positions(
        &self,
        client: &str,
    ) -> Result<(Vec<FortsPosition>, Option<FortsMoney>)> {
        let numeric_id = self.numeric_client_id(client)?;
        let payload = self
            .inner
            .conn
            .request(RQ_CLIENT_HOLDINGS, Vec::new())
            .await?;
        let holdings = parse_client_holdings(&payload).map_err(rec_err)?;
        let s = self.lock();
        let mut positions = Vec::new();
        let mut var_margin = 0i64;
        // When there are no FORTS positions the money is still FORTS.
        let mut market = 4i64;
        for h in holdings.iter().filter(|h| h.client_id == numeric_id) {
            let mut sec_code = String::new();
            let mut sec_market = 0i64;
            if let Some(sec) = s.catalog.as_ref().and_then(|c| c.security(h.sec_id)) {
                sec_code = sec.sec_code.clone();
                sec_market = i64::from(sec.market);
                market = sec_market;
            }
            // The oracle renders <forts_position><client></client> empty even for the matching
            // session client (I); forts_money carries the code.
            positions.push(FortsPosition {
                sec_id: h.sec_id,
                sec_code,
                market: sec_market,
                start_net: h.start_net,
                open_buys: h.open_buys,
                open_sells: h.open_sells,
                total_net: h.total_net,
                today_buy: h.today_buy,
                today_sell: h.today_sell,
                opt_margin: Decimal::default(),
                var_margin: Decimal::new(h.var_margin, 2),
                expiration_pos: 0,
                ..Default::default()
            });
            var_margin = var_margin.wrapping_add(h.var_margin);
        }
        let money = FortsMoney {
            client: s
                .accounts
                .client_by_id(numeric_id)
                .map(|(code, _)| code.to_owned())
                .unwrap_or_default(),
            market,
            short_name: "Деньги FORTS".to_owned(),
            var_margin: Decimal::new(var_margin, 2),
            ..Default::default()
        };
        Ok((positions, Some(money)))
    }

    /// Runs get_client_limits: the numeric client id goes in RQ_CLIENT_LIMITS (43), the limits
    /// come back in the reply (limits.md). The session flags of the DLL exchange are I: the
    /// parser tries flags&2|&4 (the full form) and falls back to the naked form.
    pub async fn client_limits(&self, client: &str) -> Result<ClientLimits> {
        let numeric_id = self.numeric_client_id(client)?;
        let payload = self.inner.conn.client_limits(numeric_id).await?;
        let mut limits = parse_client_limits(&payload, 2 | 4, false)
            .or_else(|_| parse_client_limits(&payload, 0, false))
            .map_err(rec_err)?;
        limits.client = client.to_owned();
        Ok(limits)
    }

    /// The numeric id of a client code, or the Go "unknown client" error.
    fn numeric_client_id(&self, client: &str) -> Result<i64> {
        self.lock().accounts.numeric_id(client, "").ok_or_else(|| {
            Error::InvalidArgument(format!("transaq: unknown client {}", go_quote(client)))
        })
    }
}
