//! Pure Rust TRANSAQ (Finam) native client, wire-compatible with `txmlconnector64.dll`.
#![warn(missing_docs)]

pub mod model;

pub(crate) mod crypto;
pub(crate) mod records;
pub(crate) mod wire;

#[cfg(test)]
pub(crate) mod testutil;
