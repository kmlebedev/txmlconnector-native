//! Port of `native/records/secinfo.go`: the RQ_SEC_SPEC reply and the
//! `<sec_info>` event.

use std::collections::BTreeMap;

use super::quotation::point_cost_ptr;
use super::secparam::default_pit_decimals;
use super::security::SecNew;
use super::startup::cp1251;
use super::{RecordsError, Result, malformed};
use crate::model::{self, Decimal, Symbol, Timestamp};
use crate::wire;

/// The wire type of one RQ_SEC_SPEC mask bit.
#[derive(Clone, Copy)]
enum Spec {
    /// String of at most `n` bytes.
    S(usize),
    /// Packed 32-bit value.
    L,
    /// Packed wide (64-bit) value.
    G,
    /// One byte.
    B,
}

/// The RQ_SEC_SPEC value table (RE-1 FUN_1803bac90; docs/protocol/
/// dictionaries.md). Bits not listed here are not recovered (I) and fail the
/// parse instead of desynchronising the stream.
fn spec_field(bit: u32) -> Option<Spec> {
    use Spec::{B, G, L, S};
    Some(match bit {
        0 => S(75),
        1 => S(9),
        2 => S(4),
        3 | 12 | 24..=27 | 35 => G,
        4..=11 | 13..=20 | 33 | 38 | 39 => L,
        21..=23 | 28 | 29 | 34 => B,
        30 => S(14),
        31 => S(21),
        32 => S(3),
        36 => S(12),
        37 => S(20),
        40 => S(160),
        41 => S(100),
        _ => return None,
    })
}

/// The decoded RQ_SEC_SPEC (15) record of one security: W secid, G mask,
/// values of the set bits in ascending bit order. Only the fields the
/// `<sec_info>` renderer uses are typed; the rest is collected in `values` (I).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SecSpec {
    pub(crate) sec_id: u16,
    pub(crate) mask: u64,

    pub(crate) sec_name: String,
    pub(crate) p_name: String,
    /// Bit 2: the mode currency (RUR on the demo).
    pub(crate) currency: String,
    /// Bit 3.
    pub(crate) face_value: i64,
    /// Bit 5 (FUT).
    pub(crate) clearing_price: i64,
    /// Bit 8: Unix days.
    pub(crate) mat_date: i64,
    /// Bit 9: hundredths.
    pub(crate) coupon_value: i64,
    /// Bit 10: days.
    pub(crate) coupon_period: i64,
    /// Bit 11: Unix days.
    pub(crate) coupon_date: i64,
    /// Bit 19 (FUT).
    pub(crate) min_price: i64,
    /// Bit 20 (FUT).
    pub(crate) max_price: i64,
    /// Bit 24: hundredths.
    pub(crate) buy_deposit: i64,
    /// Bit 25: hundredths.
    pub(crate) sell_deposit: i64,
    /// Bit 32: RUR in the spec, RUB in the XML.
    pub(crate) currency_id: String,
    /// Bit 36.
    pub(crate) isin: String,

    /// The raw value of every recovered integer bit (diagnostics/tests).
    pub(crate) values: BTreeMap<u32, i64>,
}

/// Decodes a stream of RQ_SEC_SPEC records (until 0xffff or the end of the
/// payload).
pub(crate) fn parse_sec_spec(payload: &[u8]) -> Result<Vec<SecSpec>> {
    let mut out = Vec::new();
    let mut r = wire::Reader::new(payload);
    while r.len() > 0 {
        if payload.ends_with(&[0xff, 0xff]) && r.len() == 2 {
            break;
        }
        let sec_id = r.uint16().map_err(|e| malformed("RQ_SEC_SPEC secid", e))?;
        if sec_id == 0xffff {
            break;
        }
        let mask = r.int64().map_err(|e| malformed("RQ_SEC_SPEC mask", e))? as u64;
        let mut spec = SecSpec {
            sec_id,
            mask,
            ..Default::default()
        };
        for bit in 0..(64 - mask.leading_zeros()) {
            if mask & (1u64 << bit) == 0 {
                continue;
            }
            let Some(field) = spec_field(bit) else {
                return Err(RecordsError::Malformed(format!(
                    "RQ_SEC_SPEC secid {sec_id}: unrecovered mask bit {bit}"
                )));
            };
            let ctx = format!("RQ_SEC_SPEC bit {bit}");
            match field {
                Spec::S(max) => {
                    // The names are cp1251 on the wire (R8/R11).
                    let value = cp1251(r.string_bytes(max).map_err(|e| malformed(&ctx, e))?);
                    spec.set_string(bit, value);
                }
                Spec::L => {
                    let v = r.int32().map_err(|e| malformed(&ctx, e))?;
                    spec.set_int(bit, i64::from(v));
                }
                Spec::G => {
                    let v = r.int64().map_err(|e| malformed(&ctx, e))?;
                    spec.set_int(bit, v);
                }
                Spec::B => {
                    let v = r.byte().map_err(|e| malformed(&ctx, e))?;
                    spec.set_int(bit, i64::from(v));
                }
            }
        }
        out.push(spec);
    }
    Ok(out)
}

impl SecSpec {
    fn set_string(&mut self, bit: u32, value: String) {
        match bit {
            0 => self.sec_name = value,
            1 => self.p_name = value,
            2 => self.currency = value,
            32 => self.currency_id = value,
            36 => self.isin = value,
            _ => {}
        }
    }

    fn set_int(&mut self, bit: u32, value: i64) {
        self.values.insert(bit, value);
        match bit {
            3 => self.face_value = value,
            5 => self.clearing_price = value,
            8 => self.mat_date = value,
            9 => self.coupon_value = value,
            10 => self.coupon_period = value,
            11 => self.coupon_date = value,
            19 => self.min_price = value,
            20 => self.max_price = value,
            24 => self.buy_deposit = value,
            25 => self.sell_deposit = value,
            _ => {}
        }
    }

    /// Builds the typed `<sec_info>` from the spec and the catalog security:
    /// the price scale, point cost and lot volume come from the default pit;
    /// the fields the spec does not carry (accruedint, put_call, opt_type, ...)
    /// stay `None` until their mask bits are recovered (I).
    pub(crate) fn info(&self, sec: &SecNew) -> model::SecInfo {
        let mut info = model::SecInfo {
            symbol: Symbol::new("", sec.sec_code.clone()),
            sec_id: self.sec_id,
            sec_name: self.sec_name.clone(),
            sec_code: sec.sec_code.clone(),
            market: i64::from(sec.market),
            p_name: self.p_name.clone(),
            isin: self.isin.clone(),
            ..Default::default()
        };
        let decimals = default_pit_decimals(sec);
        if let Some(pit) = sec.default_pit() {
            if let Some(pc) = point_cost_ptr(pit.point_cost) {
                info.point_cost = Some(pc);
            }
            if (sec.kind == 4 || sec.kind == 5) && pit.lot_size > 0 {
                info.lot_volume = Some(i64::from(pit.lot_size));
            }
        }
        let has = |bit: u32| self.mask & (1u64 << bit) != 0;
        if has(3) {
            info.face_value = Some(Decimal::new(self.face_value, decimals));
        }
        if has(5) && (sec.kind == 4 || sec.kind == 5) {
            info.clearing_price = Some(Decimal::new(self.clearing_price, decimals));
        }
        if has(19) {
            info.min_price = Some(Decimal::new(self.min_price, decimals));
        }
        if has(20) {
            info.max_price = Some(Decimal::new(self.max_price, decimals));
        }
        if has(24) {
            info.buy_deposit = Some(Decimal::new(self.buy_deposit, 2));
        }
        if has(25) {
            info.sell_deposit = Some(Decimal::new(self.sell_deposit, 2));
        }
        if has(8) {
            info.mat_date = Some(spec_date(self.mat_date));
        }
        if has(9) {
            info.coupon_value = Some(Decimal::new(self.coupon_value, 2));
        }
        if has(10) {
            info.coupon_period = Some(self.coupon_period);
        }
        if has(11) {
            info.coupon_date = Some(spec_date(self.coupon_date));
        }
        if !self.currency_id.is_empty() {
            info.currency_id = xml_currency(&self.currency_id);
        }
        info
    }
}

fn spec_date(days: i64) -> Timestamp {
    Timestamp::from_unix_secs_offset(days.saturating_mul(86400), 0)
}

/// Maps the spec currency id to the `<currencyid>` literal.
fn xml_currency(id: &str) -> String {
    if id == "RUR" { "RUB".into() } else { id.into() }
}

/// Renders a decimal with exactly `scale` digits (the DLL facevalue and money
/// fields keep their trailing zeros, e.g. 1000.0000).
#[cfg(test)]
fn spec_decimal_fixed(d: Decimal, scale: u32) -> String {
    let mut units = d.units;
    let have = u32::from(d.scale);
    if have < scale {
        units = units.wrapping_mul(pow10(scale - have));
    } else if have > scale {
        units /= pow10(have - scale);
    }
    let neg = units < 0;
    let abs = units.unsigned_abs();
    let p = pow10(scale).unsigned_abs();
    let whole = abs / p;
    let frac = format!("{:0>width$}", abs % p, width = scale as usize);
    let text = if scale > 0 {
        format!("{whole}.{frac}")
    } else {
        whole.to_string()
    };
    if neg { format!("-{text}") } else { text }
}

#[cfg(test)]
fn pow10(n: u32) -> i64 {
    (0..n).fold(1i64, |v, _| v.wrapping_mul(10))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Decimal, Timestamp};
    use crate::records::catalog::load_catalog;
    use crate::records::security::{Pit, SecNew};
    use crate::testutil::{
        assert_dec, assert_int, assert_str, dmy_hms, fixture, fixture_text, xml_attr, xml_tag,
    };
    use crate::wire::Writer;
    use std::collections::HashMap;

    // <sec_info> from the RQ_SEC_SPEC replies of the r11 capture against the 5
    // DLL callbacks (SBER, bond, SiZ6, SBER, SiZ6), typed. The catalog
    // identity/seccode/market/decimals/point_cost/lot_volume and the accruedint
    // of the bond are seeded from the expected callbacks and the S facts of
    // native/testdata/secinfo-live.md: the recorded main1 chunk does not
    // contain the bond/future secids, and accruedint is not part of RQ_SEC_SPEC
    // (I; needs further RE). Everything else is parsed from the fixture.
    #[test]
    fn sec_info_matches_dll() {
        let payload = fixture("testdata/secinfo-live.hex.gz");
        let replies = parse_sec_spec(&payload).unwrap();
        assert_eq!(replies.len(), 3, "spec replies");
        let text = fixture_text("testdata/secinfo-dll.xml.gz");
        let mut want: Vec<&str> = text.trim().split('\n').collect();
        assert_eq!(want.len(), 5, "callbacks");
        // The fixture also carries harness log lines after the callbacks: cut them.
        for line in &mut want {
            if let Some(end) = line.find("</sec_info>") {
                *line = &line[..end + "</sec_info>".len()];
            }
        }
        // Identity seeds (S): code, market, kind, decimals, point cost, lot.
        let seeds: HashMap<u16, (&str, u8, u8, u8, f64, i32)> = HashMap::from([
            (26, ("SBER", 1, 1, 2, 1.0, 0)),
            (10043, ("SU26224RMFS4", 1, 2, 4, 0.1, 0)),
            (20583, ("SiZ6", 4, 4, 0, 100.0, 1000)),
        ]);
        let mut catalog = load_catalog("main1-demo.hex.gz");
        let specs: HashMap<u16, &SecSpec> = replies.iter().map(|r| (r.sec_id, r)).collect();
        for id in [26u16, 10043, 20583] {
            let (code, market, kind, decimals, point, lot) = seeds[&id];
            catalog.add_security(SecNew {
                sec_id: id,
                sec_code: code.to_owned(),
                market,
                kind,
                pits: vec![Pit {
                    board: 1,
                    decimals,
                    point_cost: point,
                    lot_size: lot,
                    default: true,
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        for (i, id) in [26u16, 10043, 20583, 26, 20583].into_iter().enumerate() {
            let spec = specs.get(&id).unwrap_or_else(|| panic!("no spec for {id}"));
            let sec = catalog.security(id).unwrap();
            let mut info = spec.info(sec);
            if id == 10043 {
                // §8.12 oracle weakening, TEST-ONLY: accruedint is not present
                // in RQ_SEC_SPEC (I), so this field is seeded from the expected
                // DLL line instead of being parsed; production leaves it None
                // until its source is recovered.
                info.accrued_int = Some(Decimal::new(3082, 2));
                assert!(info.mat_date.is_some(), "bond mat date is empty");
            }
            let line = want[i];
            assert_eq!(
                info.sec_id.to_string(),
                xml_attr(line, "secid").unwrap(),
                "{i}"
            );
            assert_eq!(info.sec_name, xml_tag(line, "secname").unwrap(), "{i}");
            assert_eq!(info.sec_code, xml_tag(line, "seccode").unwrap(), "{i}");
            assert_eq!(info.symbol.sec_code, info.sec_code, "{i}");
            assert_eq!(
                info.market.to_string(),
                xml_tag(line, "market").unwrap(),
                "{i}"
            );
            assert_eq!(
                Some(info.p_name.as_str()).filter(|s| !s.is_empty()),
                xml_tag(line, "pname"),
                "{i}"
            );
            assert_eq!(
                Some(info.isin.as_str()).filter(|s| !s.is_empty()),
                xml_tag(line, "isin"),
                "{i}"
            );
            assert_eq!(
                Some(info.currency_id.as_str()).filter(|s| !s.is_empty()),
                xml_tag(line, "currencyid"),
                "{i}"
            );
            assert_eq!(info.reg_number, "");
            for (tag, d) in [
                ("facevalue", info.face_value),
                ("clearing_price", info.clearing_price),
                ("minprice", info.min_price),
                ("maxprice", info.max_price),
                ("buy_deposit", info.buy_deposit),
                ("sell_deposit", info.sell_deposit),
                ("coupon_value", info.coupon_value),
                ("accruedint", info.accrued_int),
                ("point_cost", info.point_cost),
            ] {
                assert_dec(line, tag, d);
            }
            assert_int(line, "coupon_period", info.coupon_period);
            assert_int(line, "lot_volume", info.lot_volume);
            for (tag, t) in [
                ("mat_date", info.mat_date),
                ("coupon_date", info.coupon_date),
            ] {
                let got = t.map(|t| dmy_hms(t)[..10].to_owned());
                assert_str(line, tag, got.as_deref());
            }
        }
        // Values copied from the DLL callback of the future (SiZ6).
        let fut = specs[&20583].info(catalog.security(20583).unwrap());
        assert_eq!(
            fut.mat_date,
            Some(Timestamp::from_civil(2026, 12, 17, 0, 0, 0, 0))
        );
        assert_eq!(fut.clearing_price, Some(Decimal::new(71478, 0)));
        assert_eq!(fut.buy_deposit, Some(Decimal::new(751686, 2)));
        assert_eq!(fut.lot_volume, Some(1000));
        assert_eq!(fut.currency_id, "RUB");
        assert_eq!(fut.sec_name, "Фьючерсный контракт Si-12.26");
    }

    #[test]
    fn parse_sec_spec_stream() {
        // Two records, terminator, and an unrecovered mask bit.
        let mut w = Writer::new();
        w.uint16(5);
        w.int64(1 | 4); // bit0 string(75), bit2 string(4)
        w.string_bytes(&[0xd2, 0xe5, 0xf1, 0xf2], 75); // cp1251 "Тест"
        w.string("RUR", 4);
        w.uint16(6);
        w.int64(1 << 3); // bit3 G
        w.int64(1000);
        w.uint16(0xffff);
        let specs = parse_sec_spec(w.bytes()).unwrap();
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].sec_name, "Тест");
        assert_eq!(specs[0].currency, "RUR");
        assert_eq!(specs[1].face_value, 1000);
        assert_eq!(specs[1].values.get(&3), Some(&1000));
        let mut bad = Writer::new();
        bad.uint16(5);
        bad.int64(1 << 50);
        assert!(
            parse_sec_spec(bad.bytes()).is_err(),
            "unrecovered mask bit accepted"
        );
        assert!(parse_sec_spec(&[0x00]).is_err());
    }

    #[test]
    fn spec_decimal_fixed_pads_and_truncates() {
        assert_eq!(spec_decimal_fixed(Decimal::new(1000, 0), 4), "1000.0000");
        assert_eq!(spec_decimal_fixed(Decimal::new(300, 2), 2), "3.00");
        assert_eq!(spec_decimal_fixed(Decimal::new(-5, 1), 2), "-0.50");
        assert_eq!(spec_decimal_fixed(Decimal::new(12345, 3), 1), "12.3");
        assert_eq!(xml_currency("RUR"), "RUB");
        assert_eq!(xml_currency("USD"), "USD");
    }
}
