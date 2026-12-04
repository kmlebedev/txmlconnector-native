//! TRANSAQ framing and the field encodings used inside request and response payloads.
//!
//! Port of `native/wire`. Nothing outside this module consumes it yet.
#![allow(dead_code, unused_imports)]

mod codec;
mod frame;
#[cfg(test)]
mod tests;

pub(crate) use codec::{Reader, Writer};
pub(crate) use frame::{
    CLIENT_BUFFER_SIZE, Direction, Error, FLAG_PLAIN, Frame, HEADER_SIZE, KIND_BYE, KIND_MASK,
    KIND_REPLY, KIND_REQUEST, Keys, MAX_PAYLOAD, crc16,
};
