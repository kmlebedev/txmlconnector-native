//! Port of `native/records/limits.go`.
use super::Result;
use super::startup::StickyReader;
use crate::model::{ClientLimits, Decimal};

/// Decodes the RQ_CLIENT_LIMITS (43) reply (limits.md, D): L client_id, then
/// the G x4 block when flags&2, then (flags&4) W coverage, L liquidity_c and
/// G x15 money fields; the stream ends with L client_id == -1. The session
/// flags and the newer-server tail are I until the oracle/S capture.
pub(crate) fn parse_client_limits(
    payload: &[u8],
    flags: u8,
    newer_server: bool,
) -> Result<ClientLimits> {
    let mut r = StickyReader::new(payload);
    let mut out = ClientLimits::default();
    loop {
        let client_id = r.int32();
        r.finish("RQ_CLIENT_LIMITS client")?;
        if client_id == -1 {
            return Ok(out);
        }
        out.client_id = u64::from(client_id as u32);
        if flags & 2 != 0 {
            let mut v = [0i64; 4];
            for x in &mut v {
                *x = r.int64();
                r.finish("RQ_CLIENT_LIMITS cbpl")?;
            }
            let dec = |n: i64| Decimal::new(n, 2);
            out.cbp_limit = dec(v[0]);
            out.cbpl_used = dec(v[1]);
            out.cbpl_planned = dec(v[2]);
            out.fob_var_margin = dec(v[3]);
        }
        if flags & 4 != 0 {
            out.coverage = r.word();
            r.finish("RQ_CLIENT_LIMITS coverage")?;
            out.liquidity_c = Decimal::new(i64::from(r.int32()), 5);
            r.finish("RQ_CLIENT_LIMITS liquidity")?;
            let money_fields = [
                &mut out.profit,
                &mut out.money_current,
                &mut out.money_reserve,
                &mut out.money_free,
                &mut out.options_premium,
                &mut out.exchange_fee,
                &mut out.forts_var_margin,
                &mut out.var_margin,
                &mut out.pcl_margin,
                &mut out.options_vm,
                &mut out.spot_buy_limit,
                &mut out.used_spot_buy_limit,
                &mut out.collat_current,
                &mut out.collat_blocked,
                &mut out.collat_free,
            ];
            for dst in money_fields {
                *dst = Decimal::new(r.int64(), 2);
                r.finish("RQ_CLIENT_LIMITS money")?;
            }
            if newer_server {
                for _ in 0..2 {
                    r.int64();
                    r.finish("RQ_CLIENT_LIMITS tail")?;
                }
            }
            return Ok(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Decimal;
    use crate::wire::Writer;

    // Pins the D RQ_CLIENT_LIMITS response layout (limits.md). No oracle
    // fixture exists yet, so the payload is synthetic (I).
    #[test]
    fn client_limits_parse_synthetic() {
        let mut w = Writer::new();
        w.int32(4096);
        w.int64(100);
        w.int64(200);
        w.int64(300);
        w.int64(400);
        w.uint16(7);
        w.int32(1234567);
        for i in 0..15 {
            w.int64((i + 1) * 100);
        }
        w.int32(-1);
        let limits = parse_client_limits(w.bytes(), 2 | 4, false).unwrap();
        assert!(
            limits.client_id == 4096 && limits.coverage == 7 && limits.cbp_limit.units == 100,
            "limits = {limits:?}"
        );
        assert_eq!(limits.money_free, Decimal::new(400, 2));
        // The go test renders <cbplimit>1.00</cbplimit>: units 100 at scale 2.
        assert_eq!(limits.cbp_limit, Decimal::new(100, 2));
        assert_eq!(limits.liquidity_c, Decimal::new(1234567, 5));
        // moneyFields order: profit .. collat_free; the first is 100, the last 1500.
        assert_eq!(limits.profit, Decimal::new(100, 2));
        assert_eq!(limits.collat_free, Decimal::new(1500, 2));
    }

    #[test]
    fn client_limits_empty() {
        let mut w = Writer::new();
        w.int32(4096);
        w.int32(-1);
        let limits = parse_client_limits(w.bytes(), 0, false).unwrap();
        assert_eq!(limits.client_id, 4096);
        // The Go XML `<clientlimits client=""></clientlimits>` renders the zero value.
        assert_eq!(
            limits,
            crate::model::ClientLimits {
                client_id: 4096,
                ..Default::default()
            }
        );
    }

    #[test]
    fn client_limits_newer_server_tail_and_truncation() {
        let mut w = Writer::new();
        w.int32(1);
        w.uint16(1);
        w.int32(0);
        for _ in 0..17 {
            w.int64(0);
        }
        assert!(parse_client_limits(w.bytes(), 4, true).is_ok());
        let cut = &w.bytes()[..w.bytes().len() - 1];
        assert!(parse_client_limits(cut, 4, true).is_err());
        assert!(parse_client_limits(&[], 0, false).is_err());
    }
}
