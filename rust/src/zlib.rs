//! A port of Go's `compress/zlib` reader and `compress/flate` decoder (Go 1.27).
//!
//! The decoder is a direct port, not a wrapper of an inflate backend: backends (miniz_oxide
//! included) accept some streams Go rejects, stall instead of failing on others, and cannot
//! report how many bytes Go would have read. Here the error class (`zlib: invalid header`,
//! `zlib: invalid checksum`, `unexpected EOF`, `flate: corrupt input before offset N`), the
//! offset N and the number of input bytes consumed (header, the bytes the bit reader pulled
//! for the deflate stream, the four trailer bytes) equal Go's, which `newsBodyPackageLen`
//! depends on to find the end of a package. Memory is bounded: output goes through a sink
//! over a 32 KiB window, and [`inflate_discard`] keeps nothing but a running adler32.
//! `flate2` stays a dev-dependency for building test streams.

use std::fmt;

/// A Go `compress/zlib` or `compress/flate` error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ZlibError {
    /// `zlib.ErrHeader`.
    InvalidHeader,
    /// `zlib.ErrDictionary`: the stream asks for a preset dictionary, Go's `NewReader` has none.
    InvalidDictionary,
    /// `zlib.ErrChecksum`.
    InvalidChecksum,
    /// `io.ErrUnexpectedEOF`: the input ends inside the header, the stream or the trailer.
    UnexpectedEof,
    /// `flate.CorruptInputError`. The offset is a best-effort value: the backend reports how
    /// many bytes it consumed, Go reports how many it had read at the point of detection.
    Corrupt(u64),
}

impl fmt::Display for ZlibError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ZlibError::InvalidHeader => f.write_str("zlib: invalid header"),
            ZlibError::InvalidDictionary => f.write_str("zlib: invalid dictionary"),
            ZlibError::InvalidChecksum => f.write_str("zlib: invalid checksum"),
            ZlibError::UnexpectedEof => f.write_str("unexpected EOF"),
            ZlibError::Corrupt(off) => write!(f, "flate: corrupt input before offset {off}"),
        }
    }
}

impl std::error::Error for ZlibError {}

/// Where a [`ZlibError`] happened, like Go's split between `zlib.NewReader` and `Read`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    /// The zlib header (`zlib.NewReader`).
    Open,
    /// The deflate stream or the trailer (`Read`).
    Read,
}

/// A failed [`inflate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) stage: Stage,
    pub(crate) error: ZlibError,
}

/// The result of a successful [`inflate`].
#[derive(Debug)]
pub(crate) struct Inflated {
    pub(crate) data: Vec<u8>,
    /// Input bytes consumed; when the output limit was reached first, the amount read by then
    /// (the trailer is not read or verified in that case).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) consumed: usize,
}

/// Running adler32.
struct Adler {
    a: u32,
    b: u32,
    n: u32,
}

impl Adler {
    fn new() -> Self {
        Adler { a: 1, b: 0, n: 0 }
    }

    fn put(&mut self, x: u8) {
        self.a += u32::from(x);
        self.b += self.a;
        self.n += 1;
        if self.n == 5552 {
            self.a %= 65521;
            self.b %= 65521;
            self.n = 0;
        }
    }

    fn sum(&self) -> u32 {
        ((self.b % 65521) << 16) | (self.a % 65521)
    }
}

/// Where decoded bytes go: the running checksum, the optional kept output and the limit.
struct Out {
    data: Option<Vec<u8>>,
    /// Stop as soon as more than this many bytes are produced (an `io.LimitReader` of
    /// `limit` bytes never delivers a later error or the trailer check).
    limit: Option<usize>,
    count: usize,
    adler: Adler,
}

impl Out {
    /// Returns false when the limit is exceeded; the byte is dropped then.
    fn put(&mut self, b: u8) -> bool {
        self.count += 1;
        if self.limit.is_some_and(|l| self.count > l) {
            return false;
        }
        self.adler.put(b);
        if let Some(d) = &mut self.data {
            d.push(b);
        }
        true
    }
}

/// Internal decoder outcome of Go's `f.err`.
enum Stop {
    Corrupt(u64),
    Eof,
    Limit,
}

const MAX_NUM_LIT: usize = 286;
const MAX_NUM_DIST: usize = 30;
const CHUNK_BITS: usize = 9;
const NUM_CHUNKS: usize = 1 << CHUNK_BITS;
const COUNT_MASK: u32 = 15;
const VALUE_SHIFT: u32 = 4;
const WINDOW: usize = 1 << 15;

/// `huffmanDecoder` of Go's flate.
#[derive(Default)]
struct Huff {
    min: usize,
    chunks: Vec<u32>,
    links: Vec<Vec<u32>>,
    link_mask: u32,
}

impl Huff {
    /// `huffmanDecoder.init`; false means an over-subscribed or incomplete code.
    fn new(lengths: &[usize]) -> Option<Huff> {
        let mut h = Huff {
            chunks: vec![0; NUM_CHUNKS],
            ..Default::default()
        };
        let mut count = [0usize; 16];
        let (mut min, mut max) = (0usize, 0usize);
        for &n in lengths {
            if n == 0 {
                continue;
            }
            if min == 0 || n < min {
                min = n;
            }
            max = max.max(n);
            count[n] += 1;
        }
        if max == 0 {
            return Some(h);
        }
        let mut code = 0usize;
        let mut nextcode = [0usize; 16];
        for i in min..=max {
            code <<= 1;
            nextcode[i] = code;
            code += count[i];
        }
        if code != 1 << max && !(code == 1 && max == 1) {
            return None;
        }
        h.min = min;
        if max > CHUNK_BITS {
            let num_links = 1usize << (max - CHUNK_BITS);
            h.link_mask = (num_links - 1) as u32;
            let link = nextcode[CHUNK_BITS + 1] >> 1;
            h.links = vec![Vec::new(); NUM_CHUNKS - link];
            for j in link..NUM_CHUNKS {
                let reverse = usize::from((j as u16).reverse_bits()) >> (16 - CHUNK_BITS);
                let off = j - link;
                h.chunks[reverse] = ((off as u32) << VALUE_SHIFT) | (CHUNK_BITS as u32 + 1);
                h.links[off] = vec![0; num_links];
            }
        }
        for (i, &n) in lengths.iter().enumerate() {
            if n == 0 {
                continue;
            }
            let code = nextcode[n];
            nextcode[n] += 1;
            let chunk = ((i as u32) << VALUE_SHIFT) | n as u32;
            let reverse = usize::from((code as u16).reverse_bits()) >> (16 - n);
            if n <= CHUNK_BITS {
                let mut off = reverse;
                while off < h.chunks.len() {
                    h.chunks[off] = chunk;
                    off += 1 << n;
                }
            } else {
                let j = reverse & (NUM_CHUNKS - 1);
                let value = (h.chunks[j] >> VALUE_SHIFT) as usize;
                let linktab = &mut h.links[value];
                let mut off = reverse >> CHUNK_BITS;
                while off < linktab.len() {
                    linktab[off] = chunk;
                    off += 1 << (n - CHUNK_BITS);
                }
            }
        }
        Some(h)
    }
}

fn fixed_huffman() -> Huff {
    let mut bits = [0usize; 288];
    for (i, b) in bits.iter_mut().enumerate() {
        *b = match i {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    Huff::new(&bits).expect("the fixed code is complete")
}

/// Go's `decompressor`: bit reader (`roffset` is `pos`), window and block loop.
struct Dec<'a> {
    input: &'a [u8],
    pos: usize,
    b: u32,
    nb: u32,
    win: Vec<u8>,
    wpos: usize,
    full: bool,
    out: &'a mut Out,
}

type R<T> = std::result::Result<T, Stop>;

const CODE_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

impl Dec<'_> {
    fn more_bits(&mut self) -> R<()> {
        let c = *self.input.get(self.pos).ok_or(Stop::Eof)?;
        self.pos += 1;
        self.b |= u32::from(c) << (self.nb & 31);
        self.nb += 8;
        Ok(())
    }

    fn need(&mut self, n: u32) -> R<()> {
        while self.nb < n {
            self.more_bits()?;
        }
        Ok(())
    }

    fn corrupt(&self) -> Stop {
        Stop::Corrupt(self.pos as u64)
    }

    fn huff_sym(&mut self, h: &Huff) -> R<usize> {
        let mut n = h.min as u32;
        let (mut nb, mut b) = (self.nb, self.b);
        loop {
            while nb < n {
                let Some(&c) = self.input.get(self.pos) else {
                    self.b = b;
                    self.nb = nb;
                    return Err(Stop::Eof);
                };
                self.pos += 1;
                b |= u32::from(c) << (nb & 31);
                nb += 8;
            }
            let mut chunk = h.chunks[(b as usize) & (NUM_CHUNKS - 1)];
            n = chunk & COUNT_MASK;
            if n > CHUNK_BITS as u32 {
                chunk = h.links[(chunk >> VALUE_SHIFT) as usize]
                    [((b >> CHUNK_BITS) & h.link_mask) as usize];
                n = chunk & COUNT_MASK;
            }
            if n <= nb {
                if n == 0 {
                    self.b = b;
                    self.nb = nb;
                    return Err(self.corrupt());
                }
                self.b = b >> (n & 31);
                self.nb = nb - n;
                return Ok((chunk >> VALUE_SHIFT) as usize);
            }
        }
    }

    fn hist_size(&self) -> usize {
        if self.full { WINDOW } else { self.wpos }
    }

    fn write_byte(&mut self, b: u8) -> R<()> {
        self.win[self.wpos] = b;
        self.wpos = (self.wpos + 1) & (WINDOW - 1);
        if self.wpos == 0 {
            self.full = true;
        }
        if self.out.put(b) {
            Ok(())
        } else {
            Err(Stop::Limit)
        }
    }

    /// Reads the three block header bits and decodes the block; returns whether it was final.
    fn next_block(&mut self, fixed: &Huff) -> R<bool> {
        self.need(3)?;
        let fin = self.b & 1 == 1;
        self.b >>= 1;
        let typ = self.b & 3;
        self.b >>= 2;
        self.nb -= 3;
        match typ {
            0 => self.data_block()?,
            1 => self.huffman_block(fixed, None)?,
            2 => {
                let (hl, hd) = self.read_huffman()?;
                self.huffman_block(&hl, Some(&hd))?;
            }
            _ => return Err(self.corrupt()),
        }
        Ok(fin)
    }

    fn data_block(&mut self) -> R<()> {
        self.nb = 0;
        self.b = 0;
        let avail = self.input.len() - self.pos;
        let nr = avail.min(4);
        let hdr = &self.input[self.pos..self.pos + nr];
        self.pos += nr;
        if nr < 4 {
            return Err(Stop::Eof);
        }
        let n = usize::from(hdr[0]) | usize::from(hdr[1]) << 8;
        let nn = usize::from(hdr[2]) | usize::from(hdr[3]) << 8;
        if nn as u16 != !(n as u16) {
            return Err(self.corrupt());
        }
        for _ in 0..n {
            let Some(&c) = self.input.get(self.pos) else {
                return Err(Stop::Eof);
            };
            self.pos += 1;
            self.write_byte(c)?;
        }
        Ok(())
    }

    fn read_huffman(&mut self) -> R<(Huff, Huff)> {
        self.need(5 + 5 + 4)?;
        let nlit = (self.b & 0x1f) as usize + 257;
        if nlit > MAX_NUM_LIT {
            return Err(self.corrupt());
        }
        self.b >>= 5;
        let ndist = (self.b & 0x1f) as usize + 1;
        if ndist > MAX_NUM_DIST {
            return Err(self.corrupt());
        }
        self.b >>= 5;
        let nclen = (self.b & 0xf) as usize + 4;
        self.b >>= 4;
        self.nb -= 5 + 5 + 4;
        let mut codebits = [0usize; 19];
        for &o in &CODE_ORDER[..nclen] {
            self.need(3)?;
            codebits[o] = (self.b & 7) as usize;
            self.b >>= 3;
            self.nb -= 3;
        }
        let h1 = Huff::new(&codebits).ok_or_else(|| self.corrupt())?;
        let mut bits = [0usize; MAX_NUM_LIT + MAX_NUM_DIST];
        let n = nlit + ndist;
        let mut i = 0;
        while i < n {
            let x = self.huff_sym(&h1)?;
            if x < 16 {
                bits[i] = x;
                i += 1;
                continue;
            }
            let (mut rep, nb, b) = match x {
                16 => {
                    if i == 0 {
                        return Err(self.corrupt());
                    }
                    (3, 2, bits[i - 1])
                }
                17 => (3, 3, 0),
                _ => (11, 7, 0),
            };
            self.need(nb)?;
            rep += (self.b & ((1 << nb) - 1)) as usize;
            self.b >>= nb;
            self.nb -= nb;
            if i + rep > n {
                return Err(self.corrupt());
            }
            for _ in 0..rep {
                bits[i] = b;
                i += 1;
            }
        }
        let (Some(mut hl), Some(hd)) = (Huff::new(&bits[..nlit]), Huff::new(&bits[nlit..n])) else {
            return Err(self.corrupt());
        };
        if hl.min < bits[256] {
            hl.min = bits[256];
        }
        Ok((hl, hd))
    }

    fn huffman_block(&mut self, hl: &Huff, hd: Option<&Huff>) -> R<()> {
        loop {
            let v = self.huff_sym(hl)?;
            let (mut length, n) = match v {
                0..=255 => {
                    self.write_byte(v as u8)?;
                    continue;
                }
                256 => return Ok(()),
                257..=264 => (v - (257 - 3), 0),
                265..=268 => (v * 2 - (265 * 2 - 11), 1),
                269..=272 => (v * 4 - (269 * 4 - 19), 2),
                273..=276 => (v * 8 - (273 * 8 - 35), 3),
                277..=280 => (v * 16 - (277 * 16 - 67), 4),
                281..=284 => (v * 32 - (281 * 32 - 131), 5),
                285 => (258, 0),
                _ => return Err(self.corrupt()),
            };
            if n > 0 {
                self.need(n)?;
                length += (self.b & ((1 << n) - 1)) as usize;
                self.b >>= n;
                self.nb -= n;
            }
            let mut dist = match hd {
                None => {
                    self.need(5)?;
                    let d = usize::from((((self.b & 0x1f) << 3) as u8).reverse_bits());
                    self.b >>= 5;
                    self.nb -= 5;
                    d
                }
                Some(hd) => self.huff_sym(hd)?,
            };
            if dist < 4 {
                dist += 1;
            } else if dist < MAX_NUM_DIST {
                let nb = ((dist - 2) >> 1) as u32;
                let mut extra = (dist & 1) << nb;
                self.need(nb)?;
                extra |= (self.b & ((1 << nb) - 1)) as usize;
                self.b >>= nb;
                self.nb -= nb;
                dist = (1 << (nb + 1)) + 1 + extra;
            } else {
                return Err(self.corrupt());
            }
            if dist > self.hist_size() {
                return Err(self.corrupt());
            }
            for _ in 0..length {
                let b = self.win[(self.wpos + WINDOW - dist) & (WINDOW - 1)];
                self.write_byte(b)?;
            }
        }
    }
}

/// Runs the deflate decoder over `input`. Returns the number of bytes the bit reader
/// consumed, or None when the output limit stopped the decoder early.
fn decode(input: &[u8], out: &mut Out) -> std::result::Result<Option<usize>, ZlibError> {
    let fixed = fixed_huffman();
    let mut d = Dec {
        input,
        pos: 0,
        b: 0,
        nb: 0,
        win: vec![0; WINDOW],
        wpos: 0,
        full: false,
        out,
    };
    loop {
        match d.next_block(&fixed) {
            Ok(true) => return Ok(Some(d.pos)),
            Ok(false) => {}
            Err(Stop::Corrupt(off)) => return Err(ZlibError::Corrupt(off)),
            Err(Stop::Eof) => return Err(ZlibError::UnexpectedEof),
            Err(Stop::Limit) => return Ok(None),
        }
    }
}

/// Port of `zlib.NewReader`'s header reading; returns the header length.
fn read_header(input: &[u8]) -> std::result::Result<usize, ZlibError> {
    if input.len() < 2 {
        return Err(ZlibError::UnexpectedEof);
    }
    let h = (u32::from(input[0]) << 8) | u32::from(input[1]);
    if input[0] & 0x0f != 8 || input[0] >> 4 > 7 || h % 31 != 0 {
        return Err(ZlibError::InvalidHeader);
    }
    if input[1] & 0x20 != 0 {
        // FDICT: Go reads the dictionary id and compares it with adler32 of the (nil)
        // dictionary, which is 1.
        let id = input.get(2..6).ok_or(ZlibError::UnexpectedEof)?;
        if u32::from_be_bytes([id[0], id[1], id[2], id[3]]) != 1 {
            return Err(ZlibError::InvalidDictionary);
        }
        return Ok(6);
    }
    Ok(2)
}

fn run(input: &[u8], mut out: Out) -> std::result::Result<(Out, usize), Failure> {
    let open = |error| Failure {
        stage: Stage::Open,
        error,
    };
    let read = |error| Failure {
        stage: Stage::Read,
        error,
    };
    let hdr = read_header(input).map_err(open)?;
    let used = decode(&input[hdr..], &mut out).map_err(read)?;
    let Some(used) = used else {
        // The limit was exceeded: nothing after it is looked at.
        return Ok((out, hdr));
    };
    let end = hdr + used;
    let trailer = input
        .get(end..end + 4)
        .ok_or_else(|| read(ZlibError::UnexpectedEof))?;
    if u32::from_be_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]) != out.adler.sum() {
        return Err(read(ZlibError::InvalidChecksum));
    }
    Ok((out, end + 4))
}

/// Inflates a zlib stream like Go's `zlib.NewReader` plus `io.ReadAll`. Bytes after the
/// trailer are ignored. With `limit`, an `io.LimitReader` of that many bytes is modelled:
/// when more output is produced, decoding stops and later errors and the trailer check are
/// not looked at; `data` then holds the first `limit` bytes.
pub(crate) fn inflate(
    input: &[u8],
    limit: Option<usize>,
) -> std::result::Result<Inflated, Failure> {
    let (out, consumed) = run(
        input,
        Out {
            data: Some(Vec::new()),
            limit,
            count: 0,
            adler: Adler::new(),
        },
    )?;
    Ok(Inflated {
        data: out.data.unwrap_or_default(),
        consumed,
    })
}

/// Like `io.Copy(io.Discard, zr)`: decodes and verifies the stream keeping no output
/// (constant memory) and returns the input bytes consumed, trailer included.
pub(crate) fn inflate_discard(input: &[u8]) -> std::result::Result<usize, Failure> {
    run(
        input,
        Out {
            data: None,
            limit: None,
            count: 0,
            adler: Adler::new(),
        },
    )
    .map(|(_, consumed)| consumed)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn pack(data: &[u8]) -> Vec<u8> {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(data).unwrap();
        z.finish().unwrap()
    }

    #[test]
    fn round_trip_and_consumed_count() {
        let data = b"hello hello hello hello".repeat(300);
        let mut z = pack(&data);
        let n = z.len();
        z.extend_from_slice(&[0x18, 0x01, 0xff]); // the next record must stay untouched
        let got = inflate(&z, None).unwrap();
        assert_eq!(got.data, data);
        assert_eq!(got.consumed, n);
    }

    #[test]
    fn empty_stream() {
        let z = pack(b"");
        let got = inflate(&z, None).unwrap();
        assert!(got.data.is_empty());
        assert_eq!(got.consumed, z.len());
    }

    #[test]
    fn go_errors() {
        let z = pack(b"some data to compress, some data to compress");
        let err = |input: &[u8]| inflate(input, None).unwrap_err();
        // Header.
        assert_eq!(err(&[]).error, ZlibError::UnexpectedEof);
        assert_eq!(err(&[0x78]).error, ZlibError::UnexpectedEof);
        assert_eq!(err(&[1, 2, 3, 4]).error, ZlibError::InvalidHeader);
        assert_eq!(err(&[1, 2, 3, 4]).stage, Stage::Open);
        // FDICT.
        assert_eq!(
            err(&[0x78, 0xbb, 0, 0, 0, 0, 0]).error,
            ZlibError::InvalidDictionary
        );
        // Truncated stream and truncated trailer.
        let f = err(&z[..z.len() / 2]);
        assert_eq!((f.stage, f.error), (Stage::Read, ZlibError::UnexpectedEof));
        assert_eq!(err(&z[..z.len() - 2]).error, ZlibError::UnexpectedEof);
        // Bad checksum.
        let mut bad = z.clone();
        *bad.last_mut().unwrap() ^= 0xff;
        assert_eq!(err(&bad).error, ZlibError::InvalidChecksum);
        assert_eq!(err(&bad).error.to_string(), "zlib: invalid checksum");
        // Corrupt deflate data (block type 3 is reserved).
        let f = err(&[0x78, 0x9c, 0x07, 0, 0, 0, 0, 0]);
        assert!(matches!(f.error, ZlibError::Corrupt(_)), "{f:?}");
        assert!(
            f.error
                .to_string()
                .starts_with("flate: corrupt input before offset ")
        );
    }

    #[test]
    fn limit_stops_without_trailer_check() {
        let z = pack(&[7u8; 1000]);
        let got = inflate(&z, Some(10)).unwrap();
        assert_eq!(got.data, [7u8; 10]);
        // The limit larger than the stream: a complete, verified read.
        let got = inflate(&z, Some(1001)).unwrap();
        assert_eq!(got.data.len(), 1000);
    }

    /// Vectors from a Go 1.27 oracle (`zlib.NewReader` over a byte counter, `io.Copy` to
    /// `io.Discard`, the loop of `newsBodyPackageLen`): the error class, the offset of
    /// `flate.CorruptInputError` and the consumed byte count are Go's. The first two are the
    /// review cases where a backend inflate gave `unexpected EOF` and `invalid checksum`.
    #[test]
    fn go_oracle_vectors() {
        let cases: &[(&str, &str)] = &[
            (
                "7801830000000001",
                "ERR flate: corrupt input before offset 2",
            ),
            (
                "78daca48cdc9c957c041030600a3100ae5",
                "ERR flate: corrupt input before offset 9",
            ),
            ("78bb00000001030000000001", "OK 12"),
            (
                "789c54a6aa1bc46b03",
                "ERR flate: corrupt input before offset 6",
            ),
            ("789c864b7491", "ERR flate: corrupt input before offset 1"),
            (
                "789cf32695ec7be3",
                "ERR flate: corrupt input before offset 4",
            ),
            ("789cbc", "ERR unexpected EOF"),
            (
                "789c297c4f822684686290a9c0779112510436",
                "ERR flate: corrupt input before offset 5",
            ),
            ("78da4a040c8000620062", "OK 10"),
            (
                "789c4ccc35131ff6614ced2dd520348b42db18",
                "ERR flate: corrupt input before offset 9",
            ),
            (
                "789c0668e1af7d8a7bc490",
                "ERR flate: corrupt input before offset 1",
            ),
            (
                "789c255ef140c7bb10212207472c8f341c1675",
                "ERR flate: corrupt input before offset 3",
            ),
            ("785e0300000000fe", "ERR zlib: invalid checksum"),
            (
                "f8daca48cdc9c957c041020600a3100ae5",
                "ERR zlib: invalid header",
            ),
            ("7801030000ff0001", "ERR zlib: invalid checksum"),
            ("7801800100feff61030000620062", "OK 14"),
            ("785e030000000001", "OK 8"),
            ("7800030000000001", "ERR zlib: invalid header"),
            ("78010300000000011801ff00", "OK 8"),
            ("785e000100feff61030000620062", "OK 14"),
        ];
        for (hexed, want) in cases {
            let input = hex::decode(hexed).unwrap();
            let got = match inflate_discard(&input) {
                Ok(n) => format!("OK {n}"),
                Err(f) => format!("ERR {}", f.error),
            };
            assert_eq!(&got, want, "{hexed}");
            let full = match inflate(&input, None) {
                Ok(g) => format!("OK {}", g.consumed),
                Err(f) => format!("ERR {}", f.error),
            };
            assert_eq!(&full, want, "{hexed} (collecting)");
        }
    }

    // A stored block larger than the window and a long match run decode and stay verified
    // (window wrap-around), and discard mode keeps the same count.
    #[test]
    fn window_wraparound_and_discard() {
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let z = pack(&data);
        assert_eq!(inflate(&z, None).unwrap().data, data);
        assert_eq!(inflate_discard(&z).unwrap(), z.len());
        let mut stored = vec![0x78, 0x01, 0x01, 0xff, 0xff, 0x00, 0x00];
        stored.extend(std::iter::repeat_n(7u8, 65535));
        let mut a = Adler::new();
        stored[7..7 + 65535].iter().for_each(|&b| a.put(b));
        stored.extend(a.sum().to_be_bytes());
        assert_eq!(inflate(&stored, None).unwrap().data.len(), 65535);
    }
}
