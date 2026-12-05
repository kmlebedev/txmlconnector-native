//! Port of `native/records/startup.go`: the RQ_STARTUP reply and the sticky
//! error reader shared by the record decoders.

use std::sync::Arc;

use encoding_rs::WINDOWS_1251;

use super::{RecordsError, Result};
use crate::model::{Board, BoardType, CandleKind, Market, SecType, Startup, SymbolColumn};
use crate::wire;

/// Converts a server string (cp1251 bytes) to UTF-8 (R8: encoding_rs, never lossy UTF-8).
///
/// Byte 0x98 is unassigned in Windows-1251: encoding_rs maps it to U+0098 (WHATWG), while
/// Go's `golang.org/x/text/encoding/charmap` decodes it to U+FFFD. Go is the reference, so
/// U+0098 is replaced; every other byte already decodes to the same code point (pinned by
/// `cp1251_table_matches_go`). In this single-byte encoding U+0098 can only come from 0x98.
pub(crate) fn cp1251(b: &[u8]) -> String {
    let s = WINDOWS_1251.decode_without_bom_handling(b).0;
    if s.contains('\u{98}') {
        s.replace('\u{98}', "\u{FFFD}")
    } else {
        s.into_owned()
    }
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

    /// The Windows-1251 table of Go's `golang.org/x/text/encoding/charmap` (generated by
    /// decoding every single byte with `charmap.Windows1251.NewDecoder().String`).
    #[rustfmt::skip]
    const GO_CP1251: [u32; 256] = [
        0x0000, 0x0001, 0x0002, 0x0003, 0x0004, 0x0005, 0x0006, 0x0007,
        0x0008, 0x0009, 0x000A, 0x000B, 0x000C, 0x000D, 0x000E, 0x000F,
        0x0010, 0x0011, 0x0012, 0x0013, 0x0014, 0x0015, 0x0016, 0x0017,
        0x0018, 0x0019, 0x001A, 0x001B, 0x001C, 0x001D, 0x001E, 0x001F,
        0x0020, 0x0021, 0x0022, 0x0023, 0x0024, 0x0025, 0x0026, 0x0027,
        0x0028, 0x0029, 0x002A, 0x002B, 0x002C, 0x002D, 0x002E, 0x002F,
        0x0030, 0x0031, 0x0032, 0x0033, 0x0034, 0x0035, 0x0036, 0x0037,
        0x0038, 0x0039, 0x003A, 0x003B, 0x003C, 0x003D, 0x003E, 0x003F,
        0x0040, 0x0041, 0x0042, 0x0043, 0x0044, 0x0045, 0x0046, 0x0047,
        0x0048, 0x0049, 0x004A, 0x004B, 0x004C, 0x004D, 0x004E, 0x004F,
        0x0050, 0x0051, 0x0052, 0x0053, 0x0054, 0x0055, 0x0056, 0x0057,
        0x0058, 0x0059, 0x005A, 0x005B, 0x005C, 0x005D, 0x005E, 0x005F,
        0x0060, 0x0061, 0x0062, 0x0063, 0x0064, 0x0065, 0x0066, 0x0067,
        0x0068, 0x0069, 0x006A, 0x006B, 0x006C, 0x006D, 0x006E, 0x006F,
        0x0070, 0x0071, 0x0072, 0x0073, 0x0074, 0x0075, 0x0076, 0x0077,
        0x0078, 0x0079, 0x007A, 0x007B, 0x007C, 0x007D, 0x007E, 0x007F,
        0x0402, 0x0403, 0x201A, 0x0453, 0x201E, 0x2026, 0x2020, 0x2021,
        0x20AC, 0x2030, 0x0409, 0x2039, 0x040A, 0x040C, 0x040B, 0x040F,
        0x0452, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
        0xFFFD, 0x2122, 0x0459, 0x203A, 0x045A, 0x045C, 0x045B, 0x045F,
        0x00A0, 0x040E, 0x045E, 0x0408, 0x00A4, 0x0490, 0x00A6, 0x00A7,
        0x0401, 0x00A9, 0x0404, 0x00AB, 0x00AC, 0x00AD, 0x00AE, 0x0407,
        0x00B0, 0x00B1, 0x0406, 0x0456, 0x0491, 0x00B5, 0x00B6, 0x00B7,
        0x0451, 0x2116, 0x0454, 0x00BB, 0x0458, 0x0405, 0x0455, 0x0457,
        0x0410, 0x0411, 0x0412, 0x0413, 0x0414, 0x0415, 0x0416, 0x0417,
        0x0418, 0x0419, 0x041A, 0x041B, 0x041C, 0x041D, 0x041E, 0x041F,
        0x0420, 0x0421, 0x0422, 0x0423, 0x0424, 0x0425, 0x0426, 0x0427,
        0x0428, 0x0429, 0x042A, 0x042B, 0x042C, 0x042D, 0x042E, 0x042F,
        0x0430, 0x0431, 0x0432, 0x0433, 0x0434, 0x0435, 0x0436, 0x0437,
        0x0438, 0x0439, 0x043A, 0x043B, 0x043C, 0x043D, 0x043E, 0x043F,
        0x0440, 0x0441, 0x0442, 0x0443, 0x0444, 0x0445, 0x0446, 0x0447,
        0x0448, 0x0449, 0x044A, 0x044B, 0x044C, 0x044D, 0x044E, 0x044F,
    ];

    #[test]
    fn cp1251_0x98_is_replacement_like_go() {
        assert_eq!(cp1251(&[0x98]), "\u{FFFD}");
        assert_eq!(cp1251(&[0xc0, 0x98, 0xff]), "\u{0410}\u{FFFD}\u{044F}");
    }

    #[test]
    fn cp1251_table_matches_go() {
        for (b, want) in GO_CP1251.iter().enumerate() {
            let got: Vec<char> = cp1251(&[b as u8]).chars().collect();
            assert_eq!(got, [char::from_u32(*want).unwrap()], "byte {b:#04x}");
        }
        let all: Vec<u8> = (0..=255u8).collect();
        let want: String = GO_CP1251
            .iter()
            .map(|&c| char::from_u32(c).unwrap())
            .collect();
        assert_eq!(cp1251(&all), want);
    }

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
