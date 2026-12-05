//! GOST 28147-89 block cipher with the vendor S-box, plus the counter-mode gamma and CFB
//! modes used by the TRANSAQ wire protocol. Ported from `native/cryptoprofile/gost.go`.

use sha1::{Digest, Sha1};

use super::tables::SBOX_TABLE;

/// Key size in bytes.
pub(crate) const KEY_SIZE: usize = 32;
/// Sync (IV) size in bytes.
pub(crate) const SYNC_SIZE: usize = 8;

/// Added modulo 2^32-1 to the high counter word.
const GAMMA_C1: u32 = 0x0101_0104;
/// Added modulo 2^32 to the low counter word.
const GAMMA_C2: u32 = 0x0101_0101;

/// Standard GOST 28147-89 encryption key schedule.
const KEY_ORDER: [usize; 32] = [
    0, 1, 2, 3, 4, 5, 6, 7, 0, 1, 2, 3, 4, 5, 6, 7, 0, 1, 2, 3, 4, 5, 6, 7, 7, 6, 5, 4, 3, 2, 1, 0,
];

/// Crypto profile errors.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    /// The key is not exactly [`KEY_SIZE`] bytes.
    #[error("crypto: key must be 32 bytes")]
    KeyLength,
}

/// A GOST 28147-89 block cipher keyed with a 256-bit key.
pub(crate) struct Cipher {
    k: [u32; 8],
}

impl Cipher {
    /// Builds a cipher from a 32-byte key.
    pub(crate) fn new(key: &[u8]) -> Result<Cipher, Error> {
        if key.len() != KEY_SIZE {
            return Err(Error::KeyLength);
        }
        let mut k = [0u32; 8];
        for (i, w) in k.iter_mut().enumerate() {
            *w = le32(&key[i * 4..]);
        }
        Ok(Cipher { k })
    }

    fn f(x: u32) -> u32 {
        let y = u32::from(SBOX_TABLE[0x300 + (x >> 24) as usize]) << 24
            | u32::from(SBOX_TABLE[0x200 + (x >> 16 & 0xff) as usize]) << 16
            | u32::from(SBOX_TABLE[0x100 + (x >> 8 & 0xff) as usize]) << 8
            | u32::from(SBOX_TABLE[(x & 0xff) as usize]);
        y.rotate_left(11)
    }

    /// Runs the 32-round GOST encryption cycle (FUN_180439d90).
    fn encrypt(&self, mut n1: u32, mut n2: u32) -> (u32, u32) {
        for &i in &KEY_ORDER {
            (n1, n2) = (n2 ^ Self::f(n1.wrapping_add(self.k[i])), n1);
        }
        (n2, n1)
    }

    fn encrypt_block(&self, n1: u32, n2: u32) -> [u8; 8] {
        let (a, b) = self.encrypt(n1, n2);
        let mut dst = [0u8; 8];
        dst[0..4].copy_from_slice(&a.to_le_bytes());
        dst[4..8].copy_from_slice(&b.to_le_bytes());
        dst
    }

    fn encrypt_sync(&self, sync: &[u8; 8]) -> [u8; 8] {
        self.encrypt_block(le32(&sync[0..]), le32(&sync[4..]))
    }

    /// Applies GOST counter mode in place (FUN_18043a520, modes +-1). It is its own inverse.
    pub(crate) fn gamma(&self, sync: [u8; SYNC_SIZE], buf: &mut [u8]) {
        let (mut n1, mut n2) = self.encrypt(le32(&sync[0..]), le32(&sync[4..]));
        for chunk in buf.chunks_mut(8) {
            let carry = u32::from(n2 > 0xfefe_fefb);
            n2 = n2.wrapping_add(GAMMA_C1).wrapping_add(carry);
            n1 = n1.wrapping_add(GAMMA_C2);
            let g = self.encrypt_block(n1, n2);
            xor_block(chunk, &g);
        }
    }

    /// Applies GOST cipher feedback encryption in place (FUN_18043a5d0, mode 2).
    pub(crate) fn cfb_encrypt(&self, sync: [u8; SYNC_SIZE], buf: &mut [u8]) {
        let mut fb = sync;
        for chunk in buf.chunks_mut(8) {
            let g = self.encrypt_sync(&fb);
            xor_block(chunk, &g);
            fb = g;
            fb[..chunk.len()].copy_from_slice(chunk);
        }
    }

    /// Reverses [`Cipher::cfb_encrypt`] in place (FUN_18043a660, mode -2).
    pub(crate) fn cfb_decrypt(&self, sync: [u8; SYNC_SIZE], buf: &mut [u8]) {
        let mut fb = sync;
        for chunk in buf.chunks_mut(8) {
            let g = self.encrypt_sync(&fb);
            let mut input = g;
            input[..chunk.len()].copy_from_slice(chunk);
            xor_block(chunk, &g);
            fb = input;
        }
    }
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// XORs the keystream block into `chunk` (at most 8 bytes).
fn xor_block(chunk: &mut [u8], g: &[u8; 8]) {
    for (d, k) in chunk.iter_mut().zip(g) {
        *d ^= k;
    }
}

/// Derives the 32-byte key used to answer the login challenge and to unwrap the session key:
/// SHA-1 of the password expanded by FUN_18043d370.
pub(crate) fn password_key(password: &str) -> Vec<u8> {
    let sum = Sha1::digest(password.as_bytes());
    expand_key(&sum, KEY_SIZE)
}

fn expand_key(src: &[u8], size: usize) -> Vec<u8> {
    let mut out = vec![0u8; size];
    let n = src.len().min(size);
    out[..n].copy_from_slice(&src[..n]);
    for i in n..size {
        let b = out[i - n].wrapping_sub(i as u8).wrapping_add(size as u8);
        out[i] = b.rotate_left(3) ^ 0x97;
    }
    out
}
