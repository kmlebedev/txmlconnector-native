//! Pure Rust TRANSAQ (Finam) native client, wire-compatible with `txmlconnector64.dll`.
#![warn(missing_docs)]

mod error;
pub mod model;

pub(crate) mod crypto;
pub(crate) mod records;
pub(crate) mod session;
pub(crate) mod wire;

pub use error::{Error, Result};

#[cfg(test)]
pub(crate) mod testutil;
