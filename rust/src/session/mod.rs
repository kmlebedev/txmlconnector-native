//! TRANSAQ session layer (port of `native/session`): the connect sequence of the built-in
//! crypto profile (connect mode 0), the authenticated [`Conn`] and the base requests.
//!
//! Transactions, session restore and the remaining requests live in their own files, named as in
//! Go.
//!
//! Nothing outside this module consumes it yet.
#![allow(dead_code, unused_imports)]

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

pub(crate) use actor::{ConnHandle, spawn};
pub(crate) use changepwd::{
    ChangePasswordReply, RQ_CHANGE_PWD, change_password_payload, parse_change_password_reply,
};
pub(crate) use errortable::{
    format_internal_error, internal_error_text, login_error_text, transaction_error_text,
};
pub(crate) use history::{RQ_HISTORY, RQ_HISTORY_EXT, history_ext_payload};
pub(crate) use inquireut::{InquireUtDocument, RQ_INQUIRE_UT, inquire_ut_payload};
pub(crate) use limits::{RQ_CLIENT_LIMITS, client_limits_request};
pub use login::{ClientInfo, Info, VersionInfo};
pub(crate) use login::{
    Config, Conn, DEFAULT_REQUEST_TIMEOUT, PROTOCOL_VERSION, RQ_CLIENT_HOLDINGS, RQ_HANDSHAKE,
    RQ_LOGIN, RQ_LOGOUT, RQ_MAIN, RQ_PWD, RQ_RECOVER, RQ_RELOGIN, RQ_SEC_SPEC, RQ_STARTUP,
    RQ_SUBSCRIBE, RQ_TIME, login_payload, pwd_payload, session_keys,
};
pub(crate) use makecondown::RQ_MAKE_COND_OWN;
pub(crate) use news::RQ_GET_NEWS;
pub(crate) use options::{
    OPTIONS_MIN_PROTOCOL, RQ_CERTAIN_OPTIONS, RQ_FAMILIY_OPTIONS, RQ_FAMILY_STRIKES,
    RQ_OPTION_FAMILIES, SERVER_VERSION_GATE, certain_options_payload, family_options_payload,
    family_strikes_payload, option_families_payload, options_reply, unsupported_request,
};
pub(crate) use portfolio::{RQ_FOND_PORTFOLIO, RQ_GET_RPS_REPO, RQ_MARGIN_POS, RQ_MARGIN_POS_LIST};
pub(crate) use recover::{ReloginReply, parse_relogin_reply, recover_payload, relogin_payload};
pub(crate) use requests::{
    MainReply, SUB_ALL_TRADES, SUB_QUOTATIONS, SUB_QUOTES, ServerTime, SubscribeItem,
    subscribe_payload,
};
pub(crate) use secspec::sec_spec_request;
pub(crate) use ticks::{RQ_SUBSCRIBE_TICKS, RQ_TICKS, TickItem, ticks_payload};
pub(crate) use transact::{
    RQ_ENFORCE_TRN_RELEASE, RQ_TRANSACT, RQ_TRNS_IN_PROGRESS, TxKind, next_local_id,
};
