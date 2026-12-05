//! Built-in TRANSAQ crypto profile (connect mode 0): GOST 28147-89 with vendor 8-bit S-boxes,
//! counter-mode gamma for client->server traffic and CFB for server->client traffic.
//!
//! Recovered from txmlconnector64-6.47.2.26.4.dll; see docs/protocol/connect.md.

mod gost;
mod tables;

pub(crate) use gost::{Cipher, Error, KEY_SIZE, SYNC_SIZE, password_key};
pub(crate) use tables::{DEFAULT_KEY, DEFAULT_SYNC};

#[cfg(test)]
mod tests;
