//! Port of `native/records/startup.go`: the RQ_STARTUP reply and the sticky
//! error reader shared by the record decoders.

use std::sync::Arc;

use encoding_rs::WINDOWS_1251;

use super::{RecordsError, Result};
use crate::model::{Board, BoardType, CandleKind, Market, SecType, Startup, SymbolColumn};
use crate::wire;

/// Converts a server string (cp1251 bytes) to UTF-8 (R8: encoding_rs, never lossy UTF-8).
pub(crate) fn cp1251(b: &[u8]) -> String {
    WINDOWS_1251.decode_without_bom_handling(b).0.into_owned()
}

/// Wraps [`wire::Reader`] with the DLL read order helpers: the first error
/// sticks and all later reads return zero values, so a decoder can read the
/// whole record and check the error once.
pub(crate) struct StickyReader<'a> {
    r: wire::Reader<'a>,
    err: Option<wire::Error>,
}

impl<'a> StickyReader<'a> {
    pub(crate) fn new(p: &'a [u8]) -> Self {
        Self {
            r: wire::Reader::new(p),
            err: None,
        }
    }

    /// Number of unread bytes.
    pub(crate) fn len(&self) -> usize {
        self.r.len()
    }

    /// True while no read has failed.
    pub(crate) fn ok(&self) -> bool {
        self.err.is_none()
    }

    /// Takes the sticky error as a record error with context.
    pub(crate) fn finish(&mut self, ctx: &str) -> Result<()> {
        match self.err.take() {
            Some(e) => Err(super::malformed(ctx, e)),
            None => Ok(()),
        }
    }

    fn get<T: Default>(
        &mut self,
        f: impl FnOnce(&mut wire::Reader<'a>) -> std::result::Result<T, wire::Error>,
    ) -> T {
        if self.err.is_some() {
            return T::default();
        }
        match f(&mut self.r) {
            Ok(v) => v,
            Err(e) => {
                self.err = Some(e);
                T::default()
            }
        }
    }

    pub(crate) fn byte(&mut self) -> u8 {
        self.get(|r| r.byte())
    }

    pub(crate) fn word(&mut self) -> u16 {
        self.get(|r| r.uint16())
    }

    pub(crate) fn int32(&mut self) -> i32 {
        self.get(|r| r.int32())
    }

    pub(crate) fn int64(&mut self) -> i64 {
        self.get(|r| r.int64())
    }

    /// Reads `n` raw bytes; `None` once an error is stuck.
    pub(crate) fn raw(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.err.is_some() {
            return None;
        }
        match self.r.raw(n) {
            Ok(v) => Some(v),
            Err(e) => {
                self.err = Some(e);
                None
            }
        }
    }

    /// Reads a wire string of at most `max` bytes and decodes it from cp1251.
    pub(crate) fn str(&mut self, max: usize) -> String {
        let b = self.get(|r| r.string_bytes(max).map(|b| b.to_vec()));
        cp1251(&b)
    }
}

/// Decodes an RQ_STARTUP reply payload.
pub(crate) fn parse_startup(p: &[u8]) -> Result<Startup> {
    let mut r = StickyReader::new(p);
    let mut s = Startup::default();
    loop {
        let id = r.byte();
        if !r.ok() || id == 0xff {
            break;
        }
        let mut m = Market {
            id,
            code: r.str(10),
            name: r.str(0x18),
            ..Default::default()
        };
        for b in &mut m.raw {
            *b = r.byte();
        }
        s.markets.push(m);
    }
    s.markets_tail = r.word();
    loop {
        let id = r.byte();
        if !r.ok() || id == 0xff {
            break;
        }
        s.board_types.push(BoardType {
            id,
            name: r.str(0x20),
            text: r.str(8),
            raw: r.byte(),
        });
    }
    loop {
        let num = r.word();
        if !r.ok() || num == 0xffff {
            break;
        }
        s.boards.push(Board {
            num,
            market: r.byte(),
            code: r.str(7),
            name: r.str(0x1e),
            word: r.word(),
            byte1: r.byte(),
            text: r.str(8),
            byte2: r.byte(),
            r#type: r.byte(),
        });
    }
    loop {
        let id = r.byte();
        if !r.ok() || id == 0xff {
            break;
        }
        let mut t = SecType {
            id,
            short_name: r.str(10),
            name: r.str(0x18),
            ..Default::default()
        };
        for b in &mut t.raw {
            *b = r.byte();
        }
        s.sec_types.push(t);
    }
    loop {
        let id = r.byte();
        if !r.ok() || id == 0xff {
            break;
        }
        s.candle_kinds.push(CandleKind {
            id,
            name: r.str(12),
            period: r.int32(),
            extra: r.int32(),
        });
    }
    loop {
        let id = r.byte();
        if !r.ok() || id == 0xff {
            break;
        }
        s.columns.push(SymbolColumn {
            id,
            group: r.byte(),
            title: r.str(0x20),
            code: r.str(0x10),
        });
    }
    r.finish("RQ_STARTUP")?;
    if r.len() != 0 {
        return Err(RecordsError::Malformed(format!(
            "RQ_STARTUP: {} trailing bytes",
            r.len()
        )));
    }
    Ok(s)
}

/// Shared handle type of the dictionaries a catalog was built from.
pub(crate) type SharedStartup = Arc<Startup>;

#[cfg(test)]
pub(crate) fn load_startup() -> crate::model::Startup {
    let p = crate::testutil::fixture("records/testdata/startup-demo.hex");
    parse_startup(&p).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_sections() {
        let s = load_startup();
        assert!(
            s.markets.len() == 9
                && s.board_types.len() == 5
                && s.boards.len() == 60
                && s.sec_types.len() == 15
                && s.candle_kinds.len() == 6
                && s.columns.len() == 64,
            "sections: markets {} boardtypes {} boards {} sectypes {} candlekinds {} columns {}",
            s.markets.len(),
            s.board_types.len(),
            s.boards.len(),
            s.sec_types.len(),
            s.candle_kinds.len(),
            s.columns.len()
        );
        let m = &s.markets[0];
        assert!(
            m.id == 15 && m.code == "ETS" && m.name == "Валютный рынок МБ",
            "first market = {m:?}"
        );
        let b = &s.boards[36];
        assert!(
            b.code == "TQBR" && b.market == 1 && b.r#type == 1,
            "TQBR = {b:?}"
        );
        let b = s.board_by_num(37).expect("BoardByNum(37)");
        assert_eq!(b.code, "TQBR");
    }

    #[test]
    fn parse_startup_rejects_truncated() {
        assert!(parse_startup(&[15, b'E', 0]).is_err());
    }
}
