//! Port of `native/records/security.go`: R_SEC_NEW (FUN_180398640).

use super::Result;
use super::startup::StickyReader;

/// A per-board parameter block inside R_SEC_NEW.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Pit {
    /// Board number from RQ_STARTUP.
    pub(crate) board: u16,
    pub(crate) lot_size: i32,
    /// Present for server protocol > 0x42 (demo: 68).
    pub(crate) lot_divider: i32,
    /// In units of 10^-decimals.
    pub(crate) min_step: i32,
    pub(crate) decimals: u8,
    pub(crate) byte1: u8,
    pub(crate) point_cost: f64,
    pub(crate) text: String,
    /// The board reported as `<board>` of the security.
    pub(crate) default: bool,
    pub(crate) int1: i32,
    pub(crate) currency: String,
}

/// An R_SEC_NEW record.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SecNew {
    pub(crate) sec_id: u16,
    pub(crate) market: u8,
    /// Security type id from the RQ_STARTUP sectype section.
    pub(crate) kind: u8,
    /// Instrclass character, 0 when derived from `kind`.
    pub(crate) class: u8,
    pub(crate) sec_code: String,
    pub(crate) short_name: String,
    pub(crate) isin: String,
    pub(crate) byte1: u8,
    pub(crate) int1: i32,
    /// Bits 0x30 mark call/put options.
    pub(crate) flags: u8,
    pub(crate) int2: i32,
    // Present for futures and options (kinds 4 and 5).
    pub(crate) deriv_flags: u8,
    pub(crate) underlying: String,
    /// Bit 1 and bit 2 feed the opmask flags.
    pub(crate) props: u8,
    pub(crate) pits: Vec<Pit>,
    pub(crate) currency: String,
    // Optional tail, present while the record has bytes left.
    pub(crate) tail1: u8,
    pub(crate) tail2: u8,
    pub(crate) tail3: i32,
    pub(crate) time_zone: [u8; 16],
    pub(crate) has_time_zone: bool,
    pub(crate) mic: String,
    pub(crate) ticker: String,
    pub(crate) tail4: i32,
    pub(crate) tail5: i32,
    pub(crate) text1: String,
    pub(crate) text2: String,
    pub(crate) tail6: u8,
    /// Bytes after the last known optional field.
    pub(crate) extra: Vec<u8>,
}

/// Decodes an R_SEC_NEW body.
pub(crate) fn parse_sec_new(body: &[u8]) -> Result<SecNew> {
    let mut r = StickyReader::new(body);
    let mut s = SecNew {
        sec_id: r.word(),
        market: r.byte(),
        kind: r.byte(),
        class: r.byte(),
        sec_code: r.str(0x19),
        short_name: r.str(0x1e),
        isin: r.str(0xc),
        byte1: r.byte(),
        int1: r.int32(),
        flags: r.byte(),
        int2: r.int32(),
        ..Default::default()
    };
    if s.kind == 4 || s.kind == 5 {
        s.deriv_flags = r.byte();
        if s.deriv_flags & 0xc != 0 {
            s.underlying = r.str(0x19);
        }
    }
    s.props = r.byte();
    loop {
        let board = r.word();
        if !r.ok() || board == 0xffff {
            break;
        }
        let mut p = Pit {
            board,
            lot_size: r.int32(),
            lot_divider: r.int32(),
            min_step: r.int32(),
            decimals: r.byte(),
            byte1: r.byte(),
            ..Default::default()
        };
        if let Some(raw) = r.raw(8) {
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            p.point_cost = f64::from_le_bytes(b);
        }
        p.text = r.str(0xc);
        p.default = r.byte() != 0;
        p.int1 = r.int32();
        p.currency = r.str(4);
        s.pits.push(p);
    }
    s.currency = r.str(4);
    if r.ok() && r.len() > 0 {
        s.tail1 = r.byte();
        s.tail2 = r.byte();
    }
    if r.ok() && r.len() > 0 {
        s.tail3 = r.int32();
        if let Some(raw) = r.raw(16) {
            s.time_zone.copy_from_slice(raw);
            s.has_time_zone = true;
        }
    }
    if r.ok() && r.len() > 0 {
        s.mic = r.str(5);
        s.ticker = r.str(0x19);
    }
    if r.ok() && r.len() > 0 {
        s.tail4 = r.int32();
        s.tail5 = r.int32();
        s.text1 = r.str(0x19);
        s.text2 = r.str(6);
    }
    if r.ok() && r.len() > 0 {
        s.tail6 = r.byte();
    }
    if r.ok() && r.len() > 0 {
        let n = r.len();
        s.extra = r.raw(n).map(<[u8]>::to_vec).unwrap_or_default();
    }
    r.finish("R_SEC_NEW")?;
    Ok(s)
}

impl SecNew {
    /// Returns the pit flagged as default, or the first one.
    pub(crate) fn default_pit(&self) -> Option<&Pit> {
        self.pits.iter().find(|p| p.default).or(self.pits.first())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::{TAG_SEC_NEW, records};
    use crate::testutil::fixture;

    // Decodes all R_SEC_NEW records of the first RQ_MAIN reply of the demo
    // session: 499 instruments, fully consumed bodies (no Extra bytes left),
    // and checks one share against the values the DLL reported.
    #[test]
    fn parse_sec_new_snapshot() {
        let (recs, err) = records(&fixture("records/testdata/main1-demo.hex.gz"));
        assert!(err.is_none(), "{err:?}");
        let mut got: Vec<SecNew> = Vec::new();
        for r in &recs {
            if r.tag != TAG_SEC_NEW {
                continue;
            }
            let s = parse_sec_new(&r.body).unwrap_or_else(|e| panic!("record {}: {e}", got.len()));
            assert!(
                s.extra.is_empty(),
                "secid {}: {} undecoded bytes",
                s.sec_id,
                s.extra.len()
            );
            got.push(s);
        }
        assert_eq!(got.len(), 499, "decoded {} securities, want 499", got.len());
        let sber = got
            .iter()
            .rfind(|s| s.sec_code == "SBER")
            .cloned()
            .unwrap_or_default();
        assert!(
            sber.sec_id == 26 && sber.market == 1 && sber.kind == 0 && !sber.pits.is_empty(),
            "SBER = {sber:?}"
        );
        let pit = sber.default_pit().expect("SBER default pit");
        assert!(
            pit.board == 37 && pit.decimals == 2,
            "SBER default pit = {pit:?}"
        );
    }
}
