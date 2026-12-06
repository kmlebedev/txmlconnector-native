//! Pure Rust TRANSAQ (Finam) native client, wire-compatible with `txmlconnector64.dll`.
//!
//! The crate dials a TRANSAQ server, logs in, loads the dictionaries and streams the market and
//! account events. The network methods of the Go `native.Client` have async counterparts in
//! `snake_case`; the state getters (`info`, `stats`, `securities`, ...) are synchronous. It needs
//! a tokio runtime.
//!
//! Errors: [`Error::is_connection_lost`] tells a lost link from a protocol or request error in a
//! custom [`Client::poll`] loop; [`Error::root`] looks through the Go-style `op: ` prefixes.
//!
//! ```no_run
//! use std::time::Duration;
//!
//! use txmlconnector_native::model::{Event, Symbol};
//! use txmlconnector_native::{Client, ClientConfig, RunOptions, Subscription};
//!
//! # async fn demo() -> Result<(), Box<dyn std::error::Error>> {
//! let cfg = ClientConfig::new(
//!     "tr1-demo5.finam.ru:3939",
//!     std::env::var("TC_LOGIN")?,
//!     std::env::var("TC_PASSWORD")?,
//! );
//! let client = Client::dial(cfg).await?;
//!
//! let sber = Symbol::new("TQBR", "SBER");
//! let mut sub = Subscription::new();
//! sub.all_trades = vec![sber.clone()];
//! sub.quotations = vec![sber];
//! client.subscribe(&sub).await?;
//!
//! client
//!     .run(RunOptions::with_rq_delay(Duration::from_millis(100)), |events| {
//!         for ev in events {
//!             match ev {
//!                 Event::Trade(t) => println!("trade {}:{} {} x {}", t.board, t.sec_code, t.price, t.quantity),
//!                 Event::ServerStatus(s) => println!("server status: {s:?}"),
//!                 _ => {}
//!             }
//!         }
//!         Ok(())
//!     })
//!     .await?;
//! # Ok(())
//! # }
//! ```
#![forbid(unsafe_code)]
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

/// Compiles the code blocks of `README.md` as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;

pub use client::{
    Client, ClientConfig, HistoryRequest, OnDictionaries, OnLoadEvent, OnLogin, OnSecurities,
    PendingTransaction, Polled, RunOptions, Stats, Subscription, TickRequest, TimeDiff,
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
