//! Payload field encodings (port of `native/wire/codec.go`). The DLL debug trace prints the
//! field kinds as C/W/Z/L/G/B.

use super::frame::Error;

/// Builds a payload.
#[derive(Debug, Default)]
pub(crate) struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Returns the built payload.
    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// Borrows the bytes written so far.
    #[cfg(test)]
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.buf
    }

    /// Writes one byte (FUN_1801be680 "C", FUN_1801be4f0).
    pub(crate) fn byte(&mut self, v: u8) {
        self.buf.push(v);
    }

    /// Writes a big-endian word (FUN_1801be710 "W").
    pub(crate) fn uint16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }

    /// Writes at most `max` bytes of `s` (cut at the first NUL) followed by NUL
    /// (FUN_1801be3e0 "Zn"). Truncation is by bytes, as in the DLL.
    pub(crate) fn string(&mut self, s: &str, max: usize) {
        self.string_bytes(s.as_bytes(), max);
    }

    /// Byte-slice form of [`Writer::string`], for non-UTF-8 (code page) text.
    pub(crate) fn string_bytes(&mut self, s: &[u8], max: usize) {
        let s = match s.iter().position(|&b| b == 0) {
            Some(i) => &s[..i],
            None => s,
        };
        let s = &s[..s.len().min(max)];
        self.buf.extend_from_slice(s);
        self.buf.push(0);
    }

    /// Writes `b` without a length prefix (FUN_1801be5d0 "Bn").
    pub(crate) fn raw(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    /// Writes a packed signed integer (FUN_1801be7d0 "L").
    pub(crate) fn int32(&mut self, v: i32) {
        self.append_packed(i64::from(v));
    }

    /// Writes a packed signed integer. Up to six extra bytes it matches FUN_1801be970; longer
    /// values use the count 7 = eight extra bytes form that FUN_1801bd9b0 reads, which covers
    /// the full i64 range.
    pub(crate) fn int64(&mut self, v: i64) {
        self.append_packed(v);
    }

    /// Encodes `v` as: first byte = low nibble of |v| << 4 | sign << 3 | count of extra bytes;
    /// extra bytes hold |v| >> 4 little-endian. Count 7 stands for eight extra bytes. The
    /// minimum 32-bit value is written as negative zero.
    fn append_packed(&mut self, v: i64) {
        let mut head = 0u8;
        let mut m = v as u64;
        if v < 0 {
            head = 8;
            m = if v == i64::from(i32::MIN) || v == i64::MIN {
                0
            } else {
                v.unsigned_abs()
            };
        }
        head |= ((m & 0xf) as u8) << 4;
        m >>= 4;
        let mut ext = [0u8; 8];
        let mut n = 0;
        while m != 0 {
            ext[n] = m as u8;
            n += 1;
            m >>= 8;
        }
        let mut count = n;
        if n == 7 {
            n = 8;
            count = 7;
        }
        if n == 8 {
            count = 7;
        }
        self.buf.push(head | count as u8);
        self.buf.extend_from_slice(&ext[..n]);
    }
}

/// Consumes a payload.
#[derive(Debug)]
pub(crate) struct Reader<'a> {
    buf: &'a [u8],
    off: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(b: &'a [u8]) -> Self {
        Reader { buf: b, off: 0 }
    }

    /// Number of unread bytes.
    pub(crate) fn len(&self) -> usize {
        self.buf.len() - self.off
    }

    /// Returns the unread bytes without consuming them (splitter helpers).
    pub(crate) fn remaining(&self) -> &'a [u8] {
        &self.buf[self.off..]
    }

    /// Consumes `n` unread bytes (splitter helpers).
    pub(crate) fn skip(&mut self, n: usize) -> Result<(), Error> {
        if n > self.len() {
            return Err(Error::ShortBuffer);
        }
        self.off += n;
        Ok(())
    }

    /// Reads one byte (FUN_1801bd290, FUN_1801bd510).
    pub(crate) fn byte(&mut self) -> Result<u8, Error> {
        let v = *self.buf.get(self.off).ok_or(Error::ShortBuffer)?;
        self.off += 1;
        Ok(v)
    }

    /// Reads a big-endian word (FUN_1801bd5d0).
    pub(crate) fn uint16(&mut self) -> Result<u16, Error> {
        let b = self.raw(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    /// Reads exactly `n` bytes (FUN_1801bd420).
    pub(crate) fn raw(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if n > self.len() {
            return Err(Error::ShortBuffer);
        }
        self.off += n;
        Ok(&self.buf[self.off - n..self.off])
    }

    /// Reads a NUL-terminated string of at most `max` bytes before the NUL (FUN_1801bd170).
    /// On failure the read position is unchanged, matching the DLL.
    pub(crate) fn string_bytes(&mut self, max: usize) -> Result<&'a [u8], Error> {
        let mut i = self.off;
        while i < self.buf.len() && i - self.off <= max {
            if self.buf[i] == 0 {
                let s = &self.buf[self.off..i];
                self.off = i + 1;
                return Ok(s);
            }
            i += 1;
        }
        Err(Error::ShortBuffer)
    }

    /// [`Reader::string_bytes`] converted lossily to UTF-8; use the byte form when the exact
    /// wire bytes matter.
    #[cfg(test)]
    pub(crate) fn string(&mut self, max: usize) -> Result<String, Error> {
        Ok(String::from_utf8_lossy(self.string_bytes(max)?).into_owned())
    }

    /// Reads a packed signed integer (FUN_1801bd7b0). Arithmetic wraps at 32 bits like the DLL.
    pub(crate) fn int32(&mut self) -> Result<i32, Error> {
        let v = self.packed(false)?;
        Ok(if v == i64::MIN { i32::MIN } else { v as i32 })
    }

    /// Reads a packed 64-bit integer (FUN_1801bd9b0): count 7 means eight extra bytes.
    pub(crate) fn int64(&mut self) -> Result<i64, Error> {
        self.packed(true)
    }

    fn packed(&mut self, wide: bool) -> Result<i64, Error> {
        let head = *self.buf.get(self.off).ok_or(Error::ShortBuffer)?;
        let mut n = usize::from(head & 7);
        if wide && n == 7 {
            n = 8;
        }
        if self.len() < n + 1 {
            return Err(Error::ShortBuffer);
        }
        let mut m = 0u64;
        for i in (1..=n).rev() {
            m = m << 8 | u64::from(self.buf[self.off + i]);
        }
        m = m << 4 | u64::from(head >> 4);
        self.off += n + 1;
        if head & 8 != 0 {
            if m == 0 {
                return Ok(i64::MIN);
            }
            return Ok((m as i64).wrapping_neg());
        }
        Ok(m as i64)
    }
}
