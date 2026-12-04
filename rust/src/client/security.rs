//! Port of `native/xmlcompat/security.go` (the typed part): converts an R_SEC_NEW record to
//! [`model::Security`] with the fields the DLL derives from the RQ_STARTUP dictionaries.
//!
//! The model is recovered from FUN_180398640 (record parse and opmask seed),
//! FUN_1801dc810/FUN_1801dcb20/FUN_1803035c0/FUN_1801dcf80 (trading checks),
//! FUN_1801dfaa0/FUN_1801e0080 (quotestype) and FUN_18011f4a0 (output), and matches the DLL on
//! all 499 demo-server instruments of the snapshot fixture.

use crate::model::{Security, SecurityOpMask, Startup};
use crate::records::{SecNew, time_zone_name};

const MARKET_MICEX: u8 = 1;
const MARKET_FORTS: u8 = 4;
const MARKET_FORTS_OPTION: u8 = 5;

/// The per-security derived state the DLL uses for `<security>`: the opmask byte, the
/// tradability gates and quotestype (Go `xmlcompat.SecurityFlags`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SecurityFlags {
    /// Opmask byte: ioc 0x01, fok 0x02, bymarket 0x04, nosplit 0x08, usecredit 0x10.
    pub(crate) op_mask: u8,
    /// `symbols&3==3`, not an index, not MCT DCF, futures/options not blocked.
    pub(crate) trading: bool,
    /// Trading and the security has a default pit.
    pub(crate) active: bool,
    /// Trading and both opmask and the record byte carry the market-permit bit.
    pub(crate) by_market: bool,
    /// 0 - none, 1 - OrderBook, 2 - Level2.
    pub(crate) quotes_type: u8,
}

/// Derives the DLL state of a record. The default pit and the board lookups follow the DLL: the
/// pit flagged default, else the first one; the quotestype gate reads the `byte2` of that pit's
/// board from RQ_STARTUP.
pub(crate) fn derive_security_flags(st: &Startup, s: &SecNew) -> SecurityFlags {
    let mut f = SecurityFlags::default();
    if let Some(t) = st.sec_type_by_id(s.kind) {
        f.op_mask = t.raw[1];
    }
    if s.props & 2 != 0 {
        f.op_mask |= 1;
    }
    if s.props & 4 != 0 {
        f.op_mask |= 2;
    }
    let pit = s.default_pit();
    f.trading = s.flags & 3 == 3
        && s.kind != 7
        && !(s.market == 0x0e && s.tail2 == 7)
        && !((s.kind == 4 || s.kind == 5) && s.deriv_flags & 4 != 0 && s.deriv_flags & 8 == 0);
    f.active = pit.is_some() && f.trading;
    f.by_market = f.trading && f.op_mask & 4 != 0 && s.flags & 4 != 0;
    // quotestype: the default board must allow quotes (RQ_STARTUP boards byte2&2), indices and
    // swaps report 0, MCT takes the value from the record tail, market 12 reports Level2,
    // everything else OrderBook.
    if s.kind != 0x11
        && let Some(pit) = pit
        && let Some(b) = st.board_by_num(pit.board)
        && b.byte2 & 2 != 0
    {
        f.quotes_type = match () {
            _ if s.market == 0x0e => s.tail1,
            _ if s.kind == 7 => 0,
            _ if s.market == 12 => 2,
            _ => 1,
        };
    }
    f
}

fn sec_type_name(kind: u8) -> &'static str {
    match kind {
        0 => "SHARE",
        1 => "BOND",
        4 => "FUT",
        5 => "OPT",
        7 => "IDX",
        14 => "MCT",
        15 => "ETS_CURRENCY",
        16 => "ETS_SWAP",
        _ => "",
    }
}

fn kind_class(kind: u8) -> Option<char> {
    match kind {
        0 => Some('E'),
        1 => Some('B'),
        4 => Some('F'),
        5 => Some('O'),
        7 => Some('I'),
        15 => Some('C'),
        16 => Some('S'),
        _ => None,
    }
}

/// `10^n` as Go's `math.Pow10` returns it: the correctly rounded float.
fn pow10(n: u8) -> f64 {
    format!("1e{n}").parse().expect("valid float literal")
}

/// Converts an R_SEC_NEW record to the typed security model using the board dictionary from
/// RQ_STARTUP. Fields verified against the DLL on all 17 176 demo-server instruments: secid,
/// seccode, shortname, instrclass, board, market, decimals, minstep, lotsize, lotdivider,
/// point_cost, sectype, currency, currencyid, sec_tz. active, opmask, quotestype, MIC and
/// ticker are derived in [`derive_security_flags`].
pub(crate) fn security_of(st: &Startup, s: &SecNew) -> Security {
    let mut out = Security {
        sec_id: i64::from(s.sec_id),
        sec_code: s.sec_code.clone(),
        short_name: s.short_name.clone(),
        market: i64::from(s.market),
        sec_type: sec_type_name(s.kind).to_owned(),
        currency: s.currency.clone(),
        ..Default::default()
    };
    if s.market == MARKET_FORTS_OPTION {
        out.market = i64::from(MARKET_FORTS);
    }
    if s.class != 0 {
        out.instr_class = char::from(s.class).to_string();
    } else if let Some(c) = kind_class(s.kind) {
        out.instr_class = c.to_string();
    }
    if out.currency.is_empty() && s.market == MARKET_MICEX {
        out.currency = "RUR".to_owned();
    }
    if s.has_time_zone {
        out.sec_tz = time_zone_name(s.time_zone).unwrap_or("").to_owned();
    }
    let f = derive_security_flags(st, s);
    out.active = f.active;
    out.quotes_type = i64::from(f.quotes_type);
    out.mic = s.mic.clone();
    out.ticker = s.ticker.clone();
    if f.active {
        out.op_mask = SecurityOpMask {
            use_credit: f.op_mask & 0x10 != 0,
            by_market: f.by_market,
            no_split: f.op_mask & 8 != 0,
            fok: f.op_mask & 2 != 0,
            ioc: f.op_mask & 1 != 0,
            imm_or_cancel: f.op_mask & 2 != 0,
            cancel_balance: f.op_mask & 1 != 0,
        };
    }
    let Some(pit) = s.default_pit() else {
        return out;
    };
    out.board = st.board_code(pit.board).to_owned();
    out.decimals = i64::from(pit.decimals);
    out.min_step = f64::from(pit.min_step) / pow10(pit.decimals);
    out.lot_size = i64::from(pit.lot_size);
    if s.market == MARKET_FORTS || s.market == MARKET_FORTS_OPTION {
        out.lot_size = 1;
    }
    out.lot_divider = i64::from(pit.lot_divider);
    out.point_cost = pit.point_cost;
    // Settlement currency of the default board, else the security currency (already defaulted
    // to RUR on MICEX); the DLL reports RUR as RUB.
    out.currency_id = pit.currency.clone();
    if out.currency_id.is_empty() {
        out.currency_id = out.currency.clone();
    }
    if out.currency_id == "RUR" {
        out.currency_id = "RUB".to_owned();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::{Catalog, parse_startup};
    use crate::testutil::fixture;

    #[test]
    fn pow10_matches_go() {
        assert_eq!(pow10(0), 1.0);
        assert_eq!(pow10(2), 100.0);
        assert_eq!(pow10(22), 1e22);
        assert_eq!(pow10(30), 1e30);
    }

    #[test]
    fn sber_is_derived_like_the_dll() {
        let st = std::sync::Arc::new(
            parse_startup(&fixture("records/testdata/startup-demo.hex")).unwrap(),
        );
        let mut cat = Catalog::new(st.clone());
        let (recs, err) = crate::records::records(&fixture("records/testdata/main1-demo.hex.gz"));
        assert!(err.is_none(), "{err:?}");
        for r in &recs {
            cat.apply_mutations(r).unwrap();
        }
        assert_eq!(cat.len(), 499);
        let (sec, _) = cat.lookup("TQBR", "SBER").expect("SBER");
        let out = security_of(&st, sec);
        assert!(out.active && out.quotes_type == 1, "{out:?}");
        assert!(
            out.op_mask.use_credit && out.op_mask.ioc && out.op_mask.by_market,
            "{out:?}"
        );
        assert_eq!(out.board, "TQBR");
        assert_eq!(out.sec_type, "SHARE");
        assert_eq!(out.instr_class.len(), 1);
        assert_eq!(out.currency_id, "RUB");
        assert_eq!(out.market, 1);
    }
}
