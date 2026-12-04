//! TRANSAQ session layer (port of `native/session`): the connect sequence of the built-in
//! crypto profile (connect mode 0), the authenticated [`Conn`] and the base requests.
//!
//! Nothing outside this module consumes it yet.
#![allow(dead_code, unused_imports)]

mod errortable;
mod login;
mod requests;

pub(crate) use errortable::{
    format_internal_error, internal_error_text, login_error_text, transaction_error_text,
};
pub use login::{ClientInfo, Info, VersionInfo};
pub(crate) use login::{
    Config, Conn, DEFAULT_REQUEST_TIMEOUT, PROTOCOL_VERSION, RQ_CLIENT_HOLDINGS, RQ_HANDSHAKE,
    RQ_LOGIN, RQ_LOGOUT, RQ_MAIN, RQ_PWD, RQ_RECOVER, RQ_RELOGIN, RQ_SEC_SPEC, RQ_STARTUP,
    RQ_SUBSCRIBE, RQ_TIME, login_payload, pwd_payload, session_keys,
};
pub(crate) use requests::{
    MainReply, SUB_ALL_TRADES, SUB_QUOTATIONS, SUB_QUOTES, ServerTime, SubscribeItem,
    subscribe_payload,
};
