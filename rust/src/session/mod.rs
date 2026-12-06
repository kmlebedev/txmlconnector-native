//! TRANSAQ session layer (port of `native/session`): the connect sequence of the built-in
//! crypto profile (connect mode 0), the authenticated [`Conn`] and the base requests.
//!
//! Transactions, session restore and the remaining requests live in their own files, named as in
//! Go.

mod actor;
mod changepwd;
mod errortable;
mod history;
mod inquireut;
mod limits;
mod login;
mod makecondown;
mod margin;
mod news;
mod options;
mod portfolio;
mod recover;
mod requests;
mod secspec;
#[cfg(test)]
mod testsupport;
mod ticks;
mod transact;

pub(crate) use actor::{ConnHandle, TransactionOutcomeCallbacks, spawn};
pub(crate) use changepwd::ChangePasswordReply;
pub(crate) use history::history_ext_payload;
pub use login::{ClientInfo, Info, VersionInfo};
pub(crate) use login::{
    Config, Conn, DEFAULT_REQUEST_TIMEOUT, RQ_CLIENT_HOLDINGS, RQ_LOGOUT, RQ_RECOVER,
};
pub(crate) use news::RQ_GET_NEWS;
pub(crate) use options::{OPTIONS_MIN_PROTOCOL, unsupported_request};
pub(crate) use requests::{
    MainReply, SUB_ALL_TRADES, SUB_QUOTATIONS, SUB_QUOTES, ServerTime, SubscribeItem,
};
pub(crate) use ticks::{TickItem, ticks_payload};
pub(crate) use transact::{TxKind, next_local_id};

// Request types that only the tests and the test server use.
#[cfg(any(test, feature = "testserver"))]
pub(crate) use history::{RQ_HISTORY, RQ_HISTORY_EXT};
#[cfg(any(test, feature = "testserver"))]
pub(crate) use login::{
    RQ_LOGIN, RQ_MAIN, RQ_PWD, RQ_RELOGIN, RQ_SEC_SPEC, RQ_STARTUP, RQ_SUBSCRIBE, RQ_TIME,
};
#[cfg(any(test, feature = "testserver"))]
pub(crate) use ticks::{RQ_SUBSCRIBE_TICKS, RQ_TICKS};
#[cfg(test)]
pub(crate) use transact::RQ_TRANSACT;
