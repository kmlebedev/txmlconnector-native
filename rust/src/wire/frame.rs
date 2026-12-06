//! TRANSAQ packet framing (port of `native/wire/frame.go`).

use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncRead, AsyncReadExt};

use crate::crypto::{self, Cipher, DEFAULT_KEY, DEFAULT_SYNC, SYNC_SIZE};

pub(crate) const HEADER_SIZE: usize = 8;
/// Largest payload length accepted by FUN_1801bfef0.
pub(crate) const MAX_PAYLOAD: usize = 0xfff0;
/// Receive size the DLL advertises in RQ_LOGIN (packet size 65520 minus the header).
pub(crate) const CLIENT_BUFFER_SIZE: usize = 65512;

// Header flag bits (byte 0).
pub(crate) const KIND_MASK: u8 = 0x03;
pub(crate) const KIND_REQUEST: u8 = 0x01;
pub(crate) const KIND_REPLY: u8 = 0x02;
pub(crate) const KIND_BYE: u8 = 0x03;
/// Marks a payload sent without encryption; the receiver skips payload decryption but still
/// checks its CRC.
pub(crate) const FLAG_PLAIN: u8 = 0x80;

/// Selects the cipher mode: the client encrypts with GOST gamma and the server with GOST CFB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    ClientToServer,
    ServerToClient,
}

/// Wire errors.
///
/// A clean close at a frame boundary (no byte read before a header) is [`Error::Eof`], as Go's
/// `io.EOF`; the recovery loop relies on it. A partial header or payload, or a short buffer in
/// the stream, is [`Error::Truncated`] (Go's `io.ErrUnexpectedEOF`); a short payload buffer is [`Error::ShortBuffer`]; `Io` carries only
/// genuine I/O failures.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("wire: header checksum mismatch")]
    HeaderCrc,
    /// A damaged payload together with the decoded header (payload left empty), so the caller
    /// can tell which reply was affected: the DLL treats a CRC failure of the RQ_RECOVER reply
    /// (type 0x40) as fatal and retries every other case.
    #[error("wire: payload checksum mismatch")]
    PayloadCrc { frame: Frame },
    #[error("wire: payload too large")]
    TooLarge,
    #[error("wire: short buffer")]
    Truncated,
    /// The payload codec ran out of bytes (Go `wire.ErrShortBuffer`): a protocol error, not a
    /// transport one.
    #[error("wire: short buffer")]
    ShortBuffer,
    /// The stream ended before the first header byte.
    #[error("EOF")]
    Eof,
    #[error("wire: {0}")]
    Io(#[from] std::io::Error),
}

impl From<crypto::Error> for Error {
    fn from(e: crypto::Error) -> Self {
        Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
    }
}

fn map_io(e: std::io::Error) -> Error {
    if e.kind() == std::io::ErrorKind::UnexpectedEof {
        Error::Truncated
    } else {
        Error::Io(e)
    }
}

/// Fills `buf`. Zero bytes read before the end of the stream is [`Error::Eof`] when
/// `eof_on_empty`, a partial read is [`Error::Truncated`].
async fn read_full<R: AsyncRead + Unpin>(
    r: &mut R,
    buf: &mut [u8],
    eof_on_empty: bool,
    progress: Option<&AtomicUsize>,
) -> Result<(), Error> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]).await {
            Ok(0) if n == 0 && eof_on_empty => return Err(Error::Eof),
            Ok(0) => return Err(Error::Truncated),
            Ok(k) => {
                n += k;
                if let Some(progress) = progress {
                    progress.fetch_add(k, Ordering::Relaxed);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(map_io(e)),
        }
    }
    Ok(())
}

/// One decrypted packet.
///
/// Plain header layout (FUN_1801bfb20): flags, type, payload length (BE16), CRC-16 of the plain
/// payload (BE16), CRC-16 of the first six header bytes (BE16). Header and payload are
/// encrypted separately, each restarting from the same key and synchronization value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Frame {
    pub(crate) flags: u8,
    pub(crate) typ: u8,
    pub(crate) payload: Vec<u8>,
}

impl Frame {
    pub(crate) fn kind(&self) -> u8 {
        self.flags & KIND_MASK
    }
}

/// Key material for both directions. The built-in profile uses the same key and sync for
/// header and payload in both directions.
pub(crate) struct Keys {
    cipher: Cipher,
    sync: [u8; SYNC_SIZE],
}

// Never print key material.
impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Keys").finish_non_exhaustive()
    }
}

impl Keys {
    pub(crate) fn new(key: &[u8], sync: [u8; SYNC_SIZE]) -> Result<Keys, Error> {
        Ok(Keys {
            cipher: Cipher::new(key)?,
            sync,
        })
    }

    /// Keys in effect before the session key is issued.
    pub(crate) fn default_keys() -> Keys {
        Keys::new(&DEFAULT_KEY, DEFAULT_SYNC).expect("built-in key is valid")
    }

    fn encrypt(&self, dir: Direction, b: &mut [u8]) {
        match dir {
            Direction::ClientToServer => self.cipher.gamma(self.sync, b),
            Direction::ServerToClient => self.cipher.cfb_encrypt(self.sync, b),
        }
    }

    fn decrypt(&self, dir: Direction, b: &mut [u8]) {
        match dir {
            Direction::ClientToServer => self.cipher.gamma(self.sync, b),
            Direction::ServerToClient => self.cipher.cfb_decrypt(self.sync, b),
        }
    }

    /// Serializes and encrypts `f` for sending in direction `dir`.
    pub(crate) fn encode(&self, dir: Direction, f: &Frame) -> Result<Vec<u8>, Error> {
        if f.payload.len() > MAX_PAYLOAD {
            return Err(Error::TooLarge);
        }
        // FUN_1801bfb20: the server keeps the header flags it was given (0x82 is a reply with a
        // plain payload) and, with FLAG_PLAIN set, sends the payload unencrypted; the client
        // masks the plain bit and always encrypts.
        let mut flags = f.flags;
        if dir == Direction::ClientToServer {
            flags &= 0x7f;
        }
        let mut out = vec![0u8; HEADER_SIZE + f.payload.len()];
        out[0] = flags;
        out[1] = f.typ;
        out[2..4].copy_from_slice(&(f.payload.len() as u16).to_be_bytes());
        out[4..6].copy_from_slice(&crc16(&f.payload).to_be_bytes());
        let hcrc = crc16(&out[..6]);
        out[6..8].copy_from_slice(&hcrc.to_be_bytes());
        out[HEADER_SIZE..].copy_from_slice(&f.payload);
        let (hdr, body) = out.split_at_mut(HEADER_SIZE);
        self.encrypt(dir, hdr);
        if !body.is_empty() && flags & FLAG_PLAIN == 0 {
            self.encrypt(dir, body);
        }
        Ok(out)
    }

    /// Decrypts and validates a header; returns (flags, type, payload length, payload CRC).
    fn decode_header(
        &self,
        dir: Direction,
        mut hdr: [u8; HEADER_SIZE],
    ) -> Result<(u8, u8, usize, u16), Error> {
        self.decrypt(dir, &mut hdr);
        if u16::from_be_bytes([hdr[6], hdr[7]]) != crc16(&hdr[..6]) {
            return Err(Error::HeaderCrc);
        }
        let n = usize::from(u16::from_be_bytes([hdr[2], hdr[3]]));
        if n > MAX_PAYLOAD {
            return Err(Error::TooLarge);
        }
        Ok((hdr[0], hdr[1], n, u16::from_be_bytes([hdr[4], hdr[5]])))
    }

    fn finish(
        &self,
        dir: Direction,
        (flags, typ, _, crc): (u8, u8, usize, u16),
        mut payload: Vec<u8>,
    ) -> Result<Frame, Error> {
        if !payload.is_empty() && flags & FLAG_PLAIN == 0 {
            self.decrypt(dir, &mut payload);
        }
        if crc != crc16(&payload) {
            // Keep the decoded header: the recovery loop distinguishes the damaged RQ_RECOVER
            // reply (fatal) from other frames (retried).
            return Err(Error::PayloadCrc {
                frame: Frame {
                    flags,
                    typ,
                    payload: Vec::new(),
                },
            });
        }
        Ok(Frame {
            flags,
            typ,
            payload,
        })
    }

    /// Reads and decrypts one frame sent in direction `dir`: exactly the header, then exactly
    /// the payload.
    pub(crate) async fn decode<R: AsyncRead + Unpin>(
        &self,
        dir: Direction,
        r: &mut R,
    ) -> Result<Frame, Error> {
        self.decode_inner(dir, r, None).await
    }

    /// Decodes one frame while reporting every consumed byte, including a partial frame left
    /// by a cancelled read.
    pub(crate) async fn decode_tracked<R: AsyncRead + Unpin>(
        &self,
        dir: Direction,
        r: &mut R,
        progress: &AtomicUsize,
    ) -> Result<Frame, Error> {
        self.decode_inner(dir, r, Some(progress)).await
    }

    async fn decode_inner<R: AsyncRead + Unpin>(
        &self,
        dir: Direction,
        r: &mut R,
        progress: Option<&AtomicUsize>,
    ) -> Result<Frame, Error> {
        let mut hdr = [0u8; HEADER_SIZE];
        read_full(r, &mut hdr, true, progress).await?;
        let h = self.decode_header(dir, hdr)?;
        let mut payload = vec![0u8; h.2];
        read_full(r, &mut payload, false, progress).await?;
        self.finish(dir, h, payload)
    }

    /// Synchronous [`Keys::decode`] over a buffer; returns the frame and the bytes consumed.
    #[cfg(test)]
    pub(crate) fn decode_bytes(&self, dir: Direction, buf: &[u8]) -> Result<(Frame, usize), Error> {
        if buf.is_empty() {
            return Err(Error::Eof);
        }
        let hdr: [u8; HEADER_SIZE] = buf
            .get(..HEADER_SIZE)
            .ok_or(Error::Truncated)?
            .try_into()
            .expect("slice length is HEADER_SIZE");
        let h = self.decode_header(dir, hdr)?;
        let end = HEADER_SIZE + h.2;
        let payload = buf.get(HEADER_SIZE..end).ok_or(Error::Truncated)?.to_vec();
        Ok((self.finish(dir, h, payload)?, end))
    }
}

/// CRC-16/CCITT-FALSE (poly 0x1021, init 0xffff), the checksum computed by FUN_18043d7c0 with
/// a byte-swapped table.
pub(crate) fn crc16(b: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    for &v in b {
        crc ^= u16::from(v) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                crc << 1 ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}
