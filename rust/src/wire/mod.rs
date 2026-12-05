//! TRANSAQ framing and the field encodings used inside request and response payloads.
//!
//! Port of `native/wire`.

mod codec;
mod frame;
#[cfg(test)]
mod tests;

pub(crate) use codec::{Reader, Writer};
pub(crate) use frame::{
    CLIENT_BUFFER_SIZE, Direction, Error, Frame, HEADER_SIZE, KIND_BYE, KIND_REPLY, KIND_REQUEST,
    Keys,
};

// Re-exports that only the tests use.
#[cfg(test)]
pub(crate) use frame::{FLAG_PLAIN, MAX_PAYLOAD, crc16};
