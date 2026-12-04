//! Pure Rust TRANSAQ (Finam) native client, wire-compatible with `txmlconnector64.dll`.
#![warn(missing_docs)]
// Every type in a public signature must be nameable from the crate root.
#![warn(unnameable_types)]

mod client;
mod error;
pub mod model;

pub(crate) mod crypto;
pub(crate) mod records;
pub(crate) mod session;
pub(crate) mod wire;
pub(crate) mod zlib;

mod transport;

pub use client::{
    Client, ClientConfig, HistoryRequest, OnDictionaries, OnLoadEvent, OnLogin, OnSecurities,
    Polled, RunOptions, Stats, Subscription, TickRequest, TimeDiff,
};
pub use error::{Error, Result};
pub use session::{ClientInfo, Info, VersionInfo};
pub use transport::{AsyncStream, DialFn};

/// A fake TRANSAQ server for offline tests (port of `native/testserver`).
///
/// Unstable, not covered by semver: available only to this crate's tests and under the
/// `testserver` feature.
#[cfg(any(test, feature = "testserver"))]
pub mod testserver;

#[cfg(test)]
pub(crate) mod testutil;
