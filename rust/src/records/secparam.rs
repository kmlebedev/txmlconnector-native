//! Port of `native/records/secparam.go`: R_SEC_PARAM (0x5e) and the
//! `<sec_info_upd>` event.

use super::security::SecNew;
use super::{Result, malformed};
use crate::model::{self, Decimal, Symbol};
use crate::wire;

/// The decoded R_SEC_PARAM (0x5e) body. The value layout follows RE-1
/// (FUN_1803d78a0, docs/protocol/dictionaries.md) and was validated against
/// the DLL callbacks of the E07 capture:
///
/// * mask 0x1/0x2/0x4: a packed 64-bit value each (the OPT "bgo" block),
/// * mask 0x8: two header bytes (meaning unknown) and a little-endian double
///   (point_cost),
/// * mask 0x10/0x20: a packed 64-bit value each (minprice/maxprice on FUT).
///
/// Only the value bits used by `<sec_info_upd>` are parsed; the bits above
/// 0x20 do not affect the callback and stay unread. A record without mask 0x8
/// is muted (DLL: no callback, validated on 18 284 live records, S).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SecParam {
    pub(crate) sec_id: u16,
    pub(crate) mask: u32,

    pub(crate) buy_deposit: i64,
    pub(crate) sell_deposit: i64,
    pub(crate) bgo_c: i64,
    pub(crate) bgo_nc: i64,
    pub(crate) bgo_buy: i64,

    /// The mode/board word that precedes the point_cost double (0x2a/0x2c in
    /// the E07 fixture; the exact semantics beyond the value are I).
    pub(crate) board: u16,
    pub(crate) point_cost: f64,
    pub(crate) has_point_cost: bool,

    pub(crate) min_price: i64,
    pub(crate) max_price: i64,
    pub(crate) has_min: bool,
    pub(crate) has_max: bool,
}

/// Decodes an R_SEC_PARAM body: W secid, L mask, then the values of the set
/// bits. Muted records (mask&0x8 == 0) stop after the mask.
pub(crate) fn parse_sec_param(body: &[u8]) -> Result<SecParam> {
    let mut r = wire::Reader::new(body);
    let sec_id = r.uint16().map_err(|e| malformed("R_SEC_PARAM secid", e))?;
    let mask = r.int64().map_err(|e| malformed("R_SEC_PARAM mask", e))?;
    let mut p = SecParam {
        sec_id,
        mask: mask as u32,
        ..Default::default()
    };
    if p.mask & 0x8 == 0 {
        return Ok(p);
    }
    if p.mask & 0x1 != 0 {
        let v = r.int64().map_err(|e| malformed("R_SEC_PARAM bit 0x1", e))?;
        p.bgo_c = v;
        p.buy_deposit = v;
    }
    if p.mask & 0x2 != 0 {
        let v = r.int64().map_err(|e| malformed("R_SEC_PARAM bit 0x2", e))?;
        p.bgo_nc = v;
        p.sell_deposit = v;
    }
    if p.mask & 0x4 != 0 {
        p.bgo_buy = r.int64().map_err(|e| malformed("R_SEC_PARAM bit 0x4", e))?;
    }
    if p.mask & 0x8 != 0 {
        p.board = r
            .uint16()
            .map_err(|e| malformed("R_SEC_PARAM point cost board", e))?;
        let raw = r
            .raw(8)
            .map_err(|e| malformed("R_SEC_PARAM point cost", e))?;
        let mut b = [0u8; 8];
        b.copy_from_slice(raw);
        p.point_cost = f64::from_le_bytes(b);
        p.has_point_cost = true;
    }
    if p.mask & 0x10 != 0 {
        p.min_price = r
            .int64()
            .map_err(|e| malformed("R_SEC_PARAM bit 0x10", e))?;
        p.has_min = true;
    }
    if p.mask & 0x20 != 0 {
        p.max_price = r
            .int64()
            .map_err(|e| malformed("R_SEC_PARAM bit 0x20", e))?;
        p.has_max = true;
    }
    Ok(p)
}

impl SecParam {
    /// Builds the typed event from the record and the catalog security: the DLL
    /// chooses the FUT form (buy_deposit/sell_deposit/minprice/maxprice) or the
    /// OPT form (bgo_c/bgo_nc/bgo_buy) by the security kind.
    pub(crate) fn sec_info_update(&self, sec: &SecNew) -> model::SecInfoUpdate {
        let mut u = model::SecInfoUpdate {
            symbol: Symbol::new("", sec.sec_code.clone()),
            sec_id: self.sec_id,
            market: i64::from(sec.market),
            kind: sec.kind,
            ..Default::default()
        };
        // The DLL's type switch throws "Wrong sectype" for a kind other than
        // 4/5. The catalog always knows the kind on the wire; for a
        // missing/unknown kind the bit 0x4 (bgo_buy) presence selects the OPT
        // form as a documented fallback (I, unit-tested).
        let opt = sec.kind == 5 || (sec.kind != 4 && self.mask & 0x4 != 0);
        if opt {
            if self.mask & 0x1 != 0 {
                u.bgo_c = Some(money_decimal(self.bgo_c));
            }
            if self.mask & 0x2 != 0 {
                u.bgo_nc = Some(money_decimal(self.bgo_nc));
            }
            if self.mask & 0x4 != 0 {
                u.bgo_buy = Some(money_decimal(self.bgo_buy));
            }
        } else {
            if self.mask & 0x1 != 0 {
                u.buy_deposit = Some(money_decimal(self.buy_deposit));
            }
            if self.mask & 0x2 != 0 {
                u.sell_deposit = Some(money_decimal(self.sell_deposit));
            }
            let decimals = default_pit_decimals(sec);
            if self.has_min {
                u.min_price = Some(Decimal::new(self.min_price, decimals));
            }
            if self.has_max {
                u.max_price = Some(Decimal::new(self.max_price, decimals));
            }
        }
        if self.has_point_cost {
            u.point_cost = Some(point_cost_decimal(self.point_cost));
        }
        u
    }
}

/// The price scale of the default mode of a security.
pub(crate) fn default_pit_decimals(sec: &SecNew) -> u8 {
    if let Some(pit) = sec.default_pit() {
        return pit.decimals;
    }
    sec.pits.first().map_or(0, |p| p.decimals)
}

/// The DLL money format: the wire value is hundredths.
fn money_decimal(units: i64) -> Decimal {
    Decimal::new(units, 2)
}

/// Renders the point_cost double as the DLL prints it: `%g` with six
/// significant digits (for example 161.947), converted to an exact [`Decimal`].
/// Zero and non-finite values give the zero decimal, as Go's `ParseInt` fails
/// on `NaN`/`+Inf`.
pub(crate) fn point_cost_decimal(v: f64) -> Decimal {
    if v == 0.0 || !v.is_finite() {
        return Decimal::default();
    }
    // Six significant digits, correctly rounded: "d.ddddde<exp>".
    let s = format!("{:.5e}", v.abs());
    let Some((mantissa, exp)) = s.split_once('e') else {
        return Decimal::default();
    };
    let Ok(exp) = exp.parse::<i32>() else {
        return Decimal::default();
    };
    let mut digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    // %g drops the trailing zeros.
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
    }
    let nd = digits.len() as i32;
    let Ok(mut units) = digits.parse::<i64>() else {
        return Decimal::default();
    };
    let mut scale;
    // %.6g uses the exponential form for exp < -4 and exp >= 6.
    if !(-4..6).contains(&exp) {
        scale = i64::from(nd - 1 - exp);
        while scale < 0 {
            units = units.wrapping_mul(10);
            scale += 1;
        }
    } else if exp + 1 >= nd {
        // An integer: the digits followed by zeros.
        units *= 10i64.pow((exp + 1 - nd) as u32);
        scale = 0;
    } else {
        scale = i64::from(nd - (exp + 1));
    }
    if v < 0.0 {
        units = -units;
    }
    // Go's uint8(scale) truncates.
    Decimal::new(units, scale as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Decimal;
    use crate::records::catalog::load_catalog;
    use crate::records::security::{Pit, SecNew};
    use crate::records::{TAG_SEC_PARAM, records};
    use crate::testutil::{assert_dec, fixture, fixture_text, xml_tag};
    use crate::wire::Writer;

    // The R_SEC_PARAM records of the E07 capture as <sec_info_upd> against the
    // 200 DLL callbacks (typed comparison; the XML byte render is the golden task).
    //
    // Limitation (docs/deepseek/task-index.md §8.12): the event window (records
    // 15 000-15 599 of the live snapshot) is outside the recorded 499-security
    // main1 chunk, and the fixture has no R_SEC_NEW for those secids. The catalog
    // is therefore seeded from the expected DLL callbacks: seccode/market
    // identity and the catalog point_cost come from those lines; the security
    // kind and the pit table are NOT seeded (the OPT/FUT form falls back to the
    // mask bit 0x4, see `SecParam::sec_info_update`). The event set, forms and
    // all wire values are compared against the DLL output independently.
    #[test]
    fn sec_info_upd_matches_dll() {
        let mut catalog = load_catalog("main1-demo.hex.gz");
        let payload = fixture("records/testdata/secparam-live.hex.gz");
        let (recs, err) = records(&payload);
        assert!(err.is_none(), "Records: {err:?}");
        let text = fixture_text("records/testdata/sec_info_upd-dll.xml.gz");
        let want: Vec<&str> = text.trim().split('\n').collect();
        assert_eq!(want.len(), 200, "DLL callbacks");
        for line in &want {
            let id: u16 = xml_tag(line, "secid").unwrap().parse().unwrap();
            let market: u8 = xml_tag(line, "market").unwrap().parse().unwrap();
            catalog.add_security(SecNew {
                sec_id: id,
                sec_code: xml_tag(line, "seccode").unwrap().to_owned(),
                market,
                ..Default::default()
            });
        }
        let mut got = Vec::new();
        let mut muted = 0;
        for rec in recs.iter().filter(|r| r.tag == TAG_SEC_PARAM) {
            let p = parse_sec_param(&rec.body).unwrap();
            if p.mask & 0x8 == 0 {
                muted += 1;
                continue;
            }
            let sec = catalog
                .security(p.sec_id)
                .expect("secid is not in the catalog");
            got.push(p.sec_info_update(sec));
        }
        assert_eq!(got.len(), want.len(), "events vs DLL callbacks");
        for (i, (u, line)) in got.iter().zip(&want).enumerate() {
            assert_eq!(
                u.sec_id.to_string(),
                xml_tag(line, "secid").unwrap(),
                "event {i}"
            );
            assert_eq!(
                u.symbol.sec_code,
                xml_tag(line, "seccode").unwrap(),
                "event {i}"
            );
            assert_eq!(
                u.market.to_string(),
                xml_tag(line, "market").unwrap(),
                "event {i}"
            );
            for (tag, v) in [
                ("buy_deposit", u.buy_deposit),
                ("sell_deposit", u.sell_deposit),
                ("minprice", u.min_price),
                ("maxprice", u.max_price),
                ("bgo_c", u.bgo_c),
                ("bgo_nc", u.bgo_nc),
                ("bgo_buy", u.bgo_buy),
                ("point_cost", u.point_cost),
            ] {
                assert_dec(line, tag, v);
            }
        }
        assert_eq!(muted, 400);
        // Values copied from the first DLL callback (OPT form).
        assert_eq!(got[0].bgo_c, Some(Decimal::new(3272739, 2)));
        assert_eq!(got[0].point_cost, Some(Decimal::new(100, 0)));
    }

    // Only set bit 0x8 makes an event; the other 400 records of the window
    // stay silent and the splitter sees no unknown record.
    #[test]
    fn sec_info_upd_skips_muted_masks() {
        let payload = fixture("records/testdata/secparam-live.hex.gz");
        let (recs, err) = records(&payload);
        assert!(err.is_none(), "Records: {err:?}");
        let (mut events, mut muted) = (0, 0);
        for rec in &recs {
            let p = parse_sec_param(&rec.body).unwrap();
            if p.mask & 0x8 != 0 {
                events += 1;
            } else {
                muted += 1;
            }
        }
        assert!(
            events == 200 && muted == 400,
            "events/muted = {events}/{muted}, want 200/400"
        );
    }

    #[test]
    fn parse_sec_param_short_body() {
        assert!(parse_sec_param(&[]).is_err());
    }

    // The %.6g exponential branch: values like 1e6 and 1e-5 must not silently
    // become zero.
    #[test]
    fn sec_info_point_cost_exponential() {
        for (value, want) in [
            (1e6, Decimal::new(1000000, 0)),
            (1e-5, Decimal::new(1, 5)),
            (161.947, Decimal::new(161947, 3)),
            (0.1, Decimal::new(1, 1)),
            (-2.5, Decimal::new(-25, 1)),
            (123456.7, Decimal::new(123457, 0)),
            (1.5e7, Decimal::new(15000000, 0)),
        ] {
            let p = SecParam {
                sec_id: 1,
                mask: 0x9,
                has_point_cost: true,
                point_cost: value,
                ..Default::default()
            };
            let u = p.sec_info_update(&SecNew::default());
            assert_eq!(u.point_cost, Some(want), "point cost {value}");
        }
        assert_eq!(point_cost_decimal(0.0), Decimal::default());
        assert_eq!(point_cost_decimal(f64::NAN), Decimal::default());
    }

    // The documented fallback: without a known security kind the bgo_buy bit 0x4
    // selects the OPT form (the DLL would throw "Wrong sectype" for a kind other
    // than 4/5, D).
    #[test]
    fn sec_info_update_kind_fallback() {
        let p = SecParam {
            sec_id: 1,
            mask: 0x5,
            bgo_c: 100,
            bgo_buy: 200,
            has_point_cost: true,
            point_cost: 100.0,
            ..Default::default()
        };
        let u = p.sec_info_update(&SecNew {
            kind: 1,
            ..Default::default()
        });
        assert!(
            u.bgo_c.is_some() && u.bgo_buy.is_some() && u.buy_deposit.is_none(),
            "unknown kind with bit 0x4 = {u:?}, want the OPT fallback"
        );
        assert_eq!(u.point_cost.map(|d| d.units), Some(100));
    }

    // The min/max price scale comes from the default pit, not the first one.
    #[test]
    fn sec_info_update_min_max_decimals() {
        let sec = SecNew {
            pits: vec![
                Pit {
                    board: 1,
                    decimals: 2,
                    ..Default::default()
                },
                Pit {
                    board: 2,
                    decimals: 4,
                    default: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let p = SecParam {
            sec_id: 1,
            mask: 0x8 | 0x10,
            board: 0x2a,
            has_point_cost: true,
            point_cost: 100.0,
            min_price: 38930,
            has_min: true,
            ..Default::default()
        };
        let u = p.sec_info_update(&sec);
        assert_eq!(
            u.min_price.map(|d| d.scale),
            Some(4),
            "minprice scale must be the default pit decimals"
        );
    }

    // The table-driven negative path.
    #[test]
    fn parse_sec_param_short_bodies() {
        let mut w = Writer::new();
        w.uint16(26);
        w.int64(0x9);
        w.int64(3272739);
        w.uint16(0x2a);
        w.raw(&[0u8; 8]);
        let full = w.into_bytes();
        for n in [
            0,
            1,
            2,
            3,
            4,
            5,
            8,
            full.len() - 9,
            full.len() - 8,
            full.len() - 1,
        ] {
            assert!(
                parse_sec_param(&full[..n]).is_err(),
                "parse_sec_param({n}/{} bytes) did not fail",
                full.len()
            );
        }
        let p = parse_sec_param(&full).unwrap();
        assert_eq!(p.board, 0x2a, "full body = {p:?}");
    }
}
