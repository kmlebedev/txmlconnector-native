//! Go `compress/zlib` semantics on top of `flate2` (raw deflate only).
//!
//! The zlib header and the adler32 trailer are handled here, not by the inflate backend, so
//! that the errors carry the Go texts (`zlib: invalid header`, `zlib: invalid checksum`,
//! `unexpected EOF`, `flate: corrupt input before offset N`) and the number of input bytes
//! consumed equals what Go's decoder reads from a `flate.Reader` (header, the bytes of the
//! deflate stream up to its last block, the four trailer bytes). Go's `newsBodyPackageLen`
//! depends on that count to find the end of a package.

use std::fmt;

use flate2::{Decompress, FlushDecompress, Status};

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
    pub(crate) consumed: usize,
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += u32::from(x);
            b += a;
        }
        a %= MOD;
        b %= MOD;
    }
    (b << 16) | a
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
        // FDICT: Go reads the dictionary id, then refuses it (no dictionary is given).
        if input.len() < 6 {
            return Err(ZlibError::UnexpectedEof);
        }
        return Err(ZlibError::InvalidDictionary);
    }
    Ok(2)
}

/// Inflates a zlib stream like Go's `zlib.NewReader` plus `io.ReadAll`. Bytes after the
/// trailer are ignored. With `limit`, decoding stops as soon as that many bytes are produced
/// (an `io.LimitReader`): later errors and the trailer are not looked at then.
pub(crate) fn inflate(
    input: &[u8],
    limit: Option<usize>,
) -> std::result::Result<Inflated, Failure> {
    let open = |error| Failure {
        stage: Stage::Open,
        error,
    };
    let read = |error| Failure {
        stage: Stage::Read,
        error,
    };
    let hdr = read_header(input).map_err(open)?;
    let body = &input[hdr..];
    let mut d = Decompress::new(false);
    let mut out: Vec<u8> = Vec::new();
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        let want = match limit {
            Some(l) => buf.len().min(l.saturating_sub(out.len())),
            None => buf.len(),
        };
        if want == 0 {
            return Ok(Inflated {
                data: out,
                consumed: hdr + d.total_in() as usize,
            });
        }
        let (in_before, out_before) = (d.total_in(), d.total_out());
        let status = d
            .decompress(
                &body[in_before as usize..],
                &mut buf[..want],
                FlushDecompress::None,
            )
            .map_err(|_| read(ZlibError::Corrupt(d.total_in())))?;
        let produced = (d.total_out() - out_before) as usize;
        out.extend_from_slice(&buf[..produced]);
        match status {
            Status::StreamEnd => break,
            _ => {
                let progressed = d.total_in() != in_before || produced != 0;
                if !progressed && (d.total_in() as usize) >= body.len() {
                    // Input exhausted inside the stream.
                    return Err(read(ZlibError::UnexpectedEof));
                }
                if !progressed {
                    return Err(read(ZlibError::Corrupt(d.total_in())));
                }
            }
        }
    }
    let end = hdr + d.total_in() as usize;
    let trailer = input
        .get(end..end + 4)
        .ok_or_else(|| read(ZlibError::UnexpectedEof))?;
    if u32::from_be_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]) != adler32(&out) {
        return Err(read(ZlibError::InvalidChecksum));
    }
    Ok(Inflated {
        data: out,
        consumed: end + 4,
    })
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
}
