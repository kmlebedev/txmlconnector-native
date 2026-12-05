//! Pure Rust TRANSAQ (Finam) native client, wire-compatible with `txmlconnector64.dll`.
//!
//! The crate dials a TRANSAQ server, logs in, loads the dictionaries and streams the market and
//! account events; every public method of the Go `native.Client` has an async counterpart.
//! It needs a tokio runtime.
//!
//! ```no_run
//! use std::time::Duration;
//!
//! use txmlconnector_native::model::{Event, Symbol};
//! use txmlconnector_native::{Client, ClientConfig, RunOptions, Subscription};
//!
//! # async fn demo() -> Result<(), Box<dyn std::error::Error>> {
//! let mut cfg = ClientConfig::default();
//! cfg.address = "tr1-demo5.finam.ru:3939".into();
//! cfg.login = std::env::var("TC_LOGIN")?;
//! cfg.password = std::env::var("TC_PASSWORD")?;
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
