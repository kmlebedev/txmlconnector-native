//! Port of `native/records/client.go`.
use super::startup::StickyReader;
use super::{Result, malformed};
use crate::wire;

// Record tags of the end of the load (task 7); the constants live in
// `records/mod.rs` (`TAG_CLIENT_NEW`, `TAG_OVERNIGHT`, `TAG_CLIENT_ASSET`,
// `TAG_UNION`) because the splitter needs them.

/// One R_CLN_NEW record (tag 0x02, FUN_1803cbc40).
///
/// Field order from RE-1 (docs/protocol/connect.md): G/L id, Z12 client code,
/// Z32 login, B flag, B type, B market, Z7 union, B, B currency id, W, B
/// ClPortSub, L, then optional fields while the record has bytes left.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ClientNew {
    pub(crate) id: i64,
    pub(crate) code: String,
    pub(crate) login: String,
    pub(crate) flag: u8,
    /// 0 spot, 1 risk, 2 leverage, 3 margin_level, 4 mct.
    pub(crate) r#type: u8,
    pub(crate) market: u8,
    pub(crate) union: String,
    pub(crate) byte1: u8,
    pub(crate) currency_id: u8,
    pub(crate) word: u16,
    pub(crate) cl_port_sub: u8,
    pub(crate) int1: i32,
    pub(crate) extra: Vec<u8>,
}

/// Decodes an R_CLN_NEW body.
pub(crate) fn parse_client_new(body: &[u8]) -> Result<ClientNew> {
    let mut r = StickyReader::new(body);
    let mut c = ClientNew {
        id: r.int64(),
        ..Default::default()
    };
    r.finish("R_CLN_NEW id")?;
    c.code = r.str(12);
    r.finish("R_CLN_NEW code")?;
    c.login = r.str(32);
    r.finish("R_CLN_NEW login")?;
    c.flag = r.byte();
    r.finish("R_CLN_NEW byte")?;
    c.r#type = r.byte();
    r.finish("R_CLN_NEW byte")?;
    c.market = r.byte();
    r.finish("R_CLN_NEW byte")?;
    c.union = r.str(7);
    r.finish("R_CLN_NEW union")?;
    c.byte1 = r.byte();
    r.finish("R_CLN_NEW byte1")?;
    c.currency_id = r.byte();
    r.finish("R_CLN_NEW currency")?;
    c.word = r.word();
    r.finish("R_CLN_NEW word")?;
    c.cl_port_sub = r.byte();
    r.finish("R_CLN_NEW port sub")?;
    c.int1 = r.int32();
    r.finish("R_CLN_NEW int")?;
    if r.len() > 0 {
        let n = r.len();
        c.extra = r.raw(n).map(<[u8]>::to_vec).unwrap_or_default();
    }
    Ok(c)
}

/// Maps the R_CLN_NEW client type enum to the `<type>` literal.
pub(crate) fn client_type_name(t: u8) -> Option<&'static str> {
    match t {
        0 => Some("spot"),
        1 => Some("risk"),
        2 => Some("leverage"),
        3 => Some("margin_level"),
        4 => Some("mct"),
        _ => None,
    }
}

/// Maps the R_CLN_NEW currency id to the `<currency>` name. Only the demo
/// value (RUB) is confirmed; the DLL throws on ids >= 9.
pub(crate) fn currency_name(id: u8) -> &'static str {
    if id == 1 { "RUB" } else { "" }
}

/// One register block of R_CLIENT_ASSET.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ClientAssetReg {
    pub(crate) reg: u8,
    /// Mask 0x01 -> `<saldoin>`.
    pub(crate) open_balance: i64,
    /// Mask 0x02, ignored by the modern server.
    pub(crate) balance: i64,
    /// Mask 0x04.
    pub(crate) bought: i64,
    /// Mask 0x08.
    pub(crate) sold: i64,
    /// Mask 0x10.
    pub(crate) blocked: i64,
    /// Mask 0x20.
    pub(crate) estimated: i64,
    /// Mask2 0x01.
    pub(crate) commission: i64,
    pub(crate) wapos_price: String,
    /// Mask2 0x04, e.g. RUR.
    pub(crate) currency: String,
}

/// One R_CLIENT_ASSET record (tag 0x3b, FUN_1803cde40).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ClientAsset {
    pub(crate) client_id: i64,
    /// 0xffff is the money asset on the demo.
    pub(crate) sym_id: u16,
    pub(crate) regs: Vec<ClientAssetReg>,
}

/// Decodes an R_CLIENT_ASSET body.
pub(crate) fn parse_client_asset(body: &[u8]) -> Result<ClientAsset> {
    let mut r = StickyReader::new(body);
    let mut a = ClientAsset {
        client_id: r.int64(),
        ..Default::default()
    };
    r.finish("R_CLIENT_ASSET client")?;
    a.sym_id = r.word();
    r.finish("R_CLIENT_ASSET sym")?;
    loop {
        let reg = r.byte();
        r.finish("R_CLIENT_ASSET reg")?;
        if reg == 0xff {
            break;
        }
        let mask = r.byte();
        r.finish("R_CLIENT_ASSET mask")?;
        let mut item = ClientAssetReg {
            reg,
            ..Default::default()
        };
        if mask & 0x01 != 0 {
            item.open_balance = r.int64();
            r.finish("R_CLIENT_ASSET open balance")?;
        }
        if mask & 0x02 != 0 {
            item.balance = r.int64();
            r.finish("R_CLIENT_ASSET balance")?;
        }
        if mask & 0x04 != 0 {
            item.bought = r.int64();
            r.finish("R_CLIENT_ASSET bought")?;
        }
        if mask & 0x08 != 0 {
            item.sold = r.int64();
            r.finish("R_CLIENT_ASSET sold")?;
        }
        if mask & 0x10 != 0 {
            item.blocked = r.int64();
            r.finish("R_CLIENT_ASSET blocked")?;
        }
        if mask & 0x20 != 0 {
            item.estimated = r.int64();
            r.finish("R_CLIENT_ASSET estimated")?;
        }
        a.regs.push(item);
    }
    let mask2 = r.byte();
    r.finish("R_CLIENT_ASSET mask2")?;
    // The second mask applies to the last register block only.
    if let Some(last) = a.regs.last_mut() {
        if mask2 & 0x01 != 0 {
            last.commission = r.int64();
            r.finish("R_CLIENT_ASSET commission")?;
        }
        if mask2 & 0x02 != 0 {
            last.wapos_price = r.str(15);
            r.finish("R_CLIENT_ASSET wapos")?;
        }
        if mask2 & 0x04 != 0 {
            last.currency = r.str(4);
            r.finish("R_CLIENT_ASSET currency")?;
        }
    }
    Ok(a)
}

/// Decodes R_OVERNIGHT (tag 0x18): one flag byte.
pub(crate) fn parse_overnight(body: &[u8]) -> Result<bool> {
    match body.first() {
        Some(b) => Ok(*b != 0),
        None => Err(malformed("R_OVERNIGHT", wire::Error::ShortBuffer)),
    }
}

/// Decodes R_UNION (tag 0x68): L id, Z20 name, Z32 category, B unicat.
#[cfg(test)]
pub(crate) fn parse_union(body: &[u8]) -> Result<String> {
    parse_union_category(body).map(|(name, _)| name)
}

/// Like [`parse_union`], also returning unicat, the margin template category
/// the DLL requests with RQ_INQUIRE_UT (S: 0x12 on production).
pub(crate) fn parse_union_category(body: &[u8]) -> Result<(String, u8)> {
    let mut r = StickyReader::new(body);
    r.int64();
    r.finish("R_UNION id")?;
    let name = r.str(20);
    r.finish("R_UNION name")?;
    r.str(32);
    r.finish("R_UNION category")?;
    let unicat = r.byte();
    r.finish("R_UNION unicat")?;
    Ok((name, unicat))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::{RecordsError, TAG_CLIENT_ASSET, TAG_CLIENT_NEW, records};
    use crate::testutil::fixture;
    use crate::wire::Writer;

    fn short_buffer(e: &RecordsError) -> bool {
        e.to_string().contains("short buffer")
    }

    // Checks the R_CLN_NEW and R_CLIENT_ASSET values of the live fixture
    // against the RE-1 tables (docs/protocol/connect.md).
    #[test]
    fn parse_end_of_load_records() {
        let (recs, err) = records(&fixture("testdata/snapshot-tail-live.hex"));
        // The rest of the E07 tail is not mapped yet (task 12).
        if let Some(e) = &err {
            assert!(matches!(e, RecordsError::Unknown { .. }), "Records: {e}");
        }
        let client = recs.iter().find(|r| r.tag == TAG_CLIENT_NEW);
        let asset = recs.iter().find(|r| r.tag == TAG_CLIENT_ASSET);
        let (Some(client), Some(asset)) = (client, asset) else {
            panic!(
                "fixture has no R_CLN_NEW/R_CLIENT_ASSET: {:?}",
                recs.iter().map(|r| r.tag).collect::<Vec<_>>()
            );
        };
        let cn = parse_client_new(&client.body).unwrap();
        assert!(
            cn.code == "TESTCLIEN" && cn.login == "TESTLOGI",
            "client strings = {:?}/{:?}",
            cn.code,
            cn.login
        );
        assert_eq!(client_type_name(cn.r#type), Some("leverage"));
        assert!(
            cn.market == 1 && cn.union.is_empty() && cn.currency_id == 1 && cn.word == 100,
            "client fields = {cn:?}"
        );
        assert_eq!(currency_name(cn.currency_id), "RUB");
        let ca = parse_client_asset(&asset.body).unwrap();
        assert!(
            ca.client_id == cn.id && ca.sym_id == 0xffff,
            "asset ids = {}/{:#06x}",
            ca.client_id,
            ca.sym_id
        );
        assert!(
            ca.regs.len() == 1
                && ca.regs[0].open_balance == 30000000
                && ca.regs[0].currency == "RUR",
            "asset regs = {:?}",
            ca.regs
        );
    }

    // Covers the records that are not in the demo fixture: R_OVERNIGHT and the
    // decompiler-only R_UNION.
    #[test]
    fn parse_overnight_and_union() {
        assert!(!parse_overnight(&[0]).unwrap());
        assert!(parse_overnight(&[1]).unwrap());
        let mut w = Writer::new();
        w.int64(42);
        w.string("TESTUNION", 20);
        w.string("TESTCAT", 32);
        w.byte(7);
        assert_eq!(parse_union(w.bytes()).unwrap(), "TESTUNION");
        assert_eq!(
            parse_union_category(w.bytes()).unwrap(),
            ("TESTUNION".to_owned(), 7)
        );
    }

    // The negative paths of the end-of-load parsers.
    #[test]
    fn parse_short_bodies() {
        assert!(short_buffer(&parse_client_new(&[]).unwrap_err()));
        assert!(short_buffer(&parse_client_new(&[0x01]).unwrap_err()));
        assert!(short_buffer(&parse_client_asset(&[]).unwrap_err()));
        assert!(short_buffer(&parse_union(&[]).unwrap_err()));
        assert!(short_buffer(&parse_overnight(&[]).unwrap_err()));
    }

    // R8: cp1251 strings are decoded, not read as lossy UTF-8.
    #[test]
    fn parse_client_new_cp1251() {
        let mut w = Writer::new();
        w.int64(5);
        w.string_bytes(b"CODE", 12);
        w.string_bytes(&[0xcf, 0xf0, 0xe8, 0xe2], 32); // "Прив" in cp1251
        w.raw(&[1, 2, 1]);
        w.string("UNI", 7);
        w.byte(0);
        w.byte(1);
        w.uint16(100);
        w.byte(0);
        w.int32(0);
        w.raw(&[9, 9]);
        let cn = parse_client_new(w.bytes()).unwrap();
        assert_eq!(cn.login, "Прив");
        assert_eq!(cn.extra, vec![9, 9]);
    }
}
