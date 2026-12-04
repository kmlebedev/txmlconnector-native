//! Port of `ClientHolding` and `ParseClientHoldings` of `native/records/positions.go`: the
//! RQ_CLIENT_HOLDINGS (42) reply of get_forts_positions.

use super::{RecordsError, Result, malformed};
use crate::wire;

/// One record of the RQ_CLIENT_HOLDINGS (42) reply: L client_id, W secid, G
/// startnet/todaybuy/todaysell/totalnet/openbuys/opensells/varmargin, B mask (+ optional blocks,
/// I) and a L -1 terminator (D + O).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ClientHolding {
    pub(crate) client_id: i64,
    pub(crate) sec_id: u16,
    pub(crate) start_net: i64,
    pub(crate) today_buy: i64,
    pub(crate) today_sell: i64,
    pub(crate) total_net: i64,
    pub(crate) open_buys: i64,
    pub(crate) open_sells: i64,
    pub(crate) var_margin: i64,
    pub(crate) mask: u8,
}

/// Decodes the RQ_CLIENT_HOLDINGS reply. The reply starts with eight G values (the headers; a
/// newer server reads two more, I).
pub(crate) fn parse_client_holdings(payload: &[u8]) -> Result<Vec<ClientHolding>> {
    let mut r = wire::Reader::new(payload);
    for _ in 0..8 {
        r.int64()
            .map_err(|e| malformed("RQ_CLIENT_HOLDINGS header", e))?;
    }
    let mut out = Vec::new();
    loop {
        let client_id = r
            .int32()
            .map_err(|e| malformed("RQ_CLIENT_HOLDINGS client", e))?;
        if client_id == -1 {
            return Ok(out);
        }
        let mut h = ClientHolding {
            client_id: i64::from(client_id),
            ..Default::default()
        };
        h.sec_id = r
            .uint16()
            .map_err(|e| malformed("RQ_CLIENT_HOLDINGS secid", e))?;
        for field in [
            &mut h.start_net,
            &mut h.today_buy,
            &mut h.today_sell,
            &mut h.total_net,
            &mut h.open_buys,
            &mut h.open_sells,
            &mut h.var_margin,
        ] {
            *field = r
                .int64()
                .map_err(|e| malformed("RQ_CLIENT_HOLDINGS field", e))?;
        }
        h.mask = r
            .byte()
            .map_err(|e| malformed("RQ_CLIENT_HOLDINGS mask", e))?;
        // Mask-selected blocks are not recovered (I); the oracle fixture uses 0.
        if h.mask != 0 {
            return Err(RecordsError::Malformed(format!(
                "RQ_CLIENT_HOLDINGS: mask {:#x} fields are not recovered (I)",
                h.mask
            )));
        }
        out.push(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::fixture;

    /// The O reply of get_forts_positions (position-forts-inject.hex): one SiZ6 holding.
    #[test]
    fn parses_the_oracle_reply() {
        let holdings =
            parse_client_holdings(&fixture("records/testdata/position-forts-inject.hex")).unwrap();
        assert_eq!(holdings.len(), 1);
        let h = &holdings[0];
        assert_eq!(h.sec_id, 20583);
        assert_eq!(
            (h.start_net, h.today_buy, h.today_sell, h.total_net),
            (100, 200, 300, 400)
        );
        assert_eq!((h.open_buys, h.open_sells), (500, 600));
        assert_eq!(h.mask, 0);
    }

    #[test]
    fn rejects_short_and_masked_replies() {
        let full = fixture("records/testdata/position-forts-inject.hex");
        assert!(parse_client_holdings(&full[..7]).is_err());
        assert!(parse_client_holdings(&full[..full.len() - 1]).is_err());
        let mut masked = full.clone();
        let mask_at = masked.len() - 2;
        masked[mask_at] = 1;
        let err = parse_client_holdings(&masked).unwrap_err();
        assert!(err.to_string().contains("not recovered (I)"), "{err}");
    }
}
