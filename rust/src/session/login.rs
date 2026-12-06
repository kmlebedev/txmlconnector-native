//! Port of `native/session/login.go`: login, the authenticated connection and the
//! request/reply exchange, recovered from txmlconnector64-6.47.2.26.4.dll (FUN_1803895c0).
//! See docs/protocol/connect.md.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use super::errortable::login_error_text;
use crate::crypto::{Cipher, DEFAULT_SYNC, KEY_SIZE, SYNC_SIZE, password_key};
use crate::records::cp1251;
use crate::wire::{self, Direction, Frame, Keys, Reader, Writer};
use crate::{Error, Result};

// Request types: the constant passed with each name to FUN_180355d50.
/// RQ_LOGIN.
pub(crate) const RQ_LOGIN: u8 = 1;
/// RQ_LOGOUT, sent without waiting for a reply.
pub(crate) const RQ_LOGOUT: u8 = 2;
/// RQ_MAIN, polls queued server events.
pub(crate) const RQ_MAIN: u8 = 5;
/// RQ_STARTUP.
pub(crate) const RQ_STARTUP: u8 = 9;
/// RQ_SUBSCRIBE.
pub(crate) const RQ_SUBSCRIBE: u8 = 10;
/// RQ_SEC_SPEC.
pub(crate) const RQ_SEC_SPEC: u8 = 15;
/// RQ_CLIENT_HOLDINGS.
pub(crate) const RQ_CLIENT_HOLDINGS: u8 = 42;
/// RQ_PWD.
pub(crate) const RQ_PWD: u8 = 46;
/// RQ_TIME.
pub(crate) const RQ_TIME: u8 = 50;
/// RQ_RELOGIN (short recovery path).
pub(crate) const RQ_RELOGIN: u8 = 63;
/// RQ_RECOVER (short recovery path).
pub(crate) const RQ_RECOVER: u8 = 64;

// Constant RQ_LOGIN fields written by FUN_1803895c0.
const LOGIN_MAGIC: u8 = b'x';
/// Logged as "PRO# x/78".
pub(crate) const PROTOCOL_VERSION: u16 = 78;
/// Meaning unknown.
const LOGIN_WORD2: u16 = 1;
/// Used while DAT_1809dd9c0 is 0.
const LOGIN_WORD3: u16 = 0x21c;

const MAX_LOGIN: usize = 12;
const MAX_COMPUTER_NAME: usize = 16;
const MAX_USER_NAME: usize = 32;
const MAX_OS_NAME: usize = 80;
const MAX_ADDRESSES: usize = 4;
/// Matches the DLL default of 20 s.
pub(crate) const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

// Login response flag bits (byte 0 of the RQ_LOGIN reply).
const LOGIN_HAS_VERSION: u8 = 0x01;
/// DLL returns code 0xc; meaning unknown.
const LOGIN_REJECTED_4: u8 = 0x04;
/// DLL returns code 0xd; meaning unknown.
const LOGIN_REJECTED_8: u8 = 0x08;

/// RQ_PWD status followed by a text message.
const PWD_STATUS_MESSAGE: u8 = 0x0e;

/// The host description sent in RQ_PWD. The DLL fills it from GetComputerNameA, GetUserNameA,
/// GetVersionExA and network adapter data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClientInfo {
    /// Computer name (at most 16 bytes on the wire).
    pub computer_name: String,
    /// User name (at most 32 bytes on the wire).
    pub user_name: String,
    /// OS description (at most 80 bytes on the wire).
    pub os: String,
    /// The 64-bit value the DLL sends after the OS string.
    pub hardware_id: i64,
    /// Up to four non-zero 32-bit values (adapter addresses).
    pub addresses: Vec<i32>,
    /// The final byte (global DAT_1809d4064, observed 0).
    pub trailer: u8,
}

/// Login parameters.
#[derive(Clone, Default)]
pub(crate) struct Config {
    pub(crate) login: String,
    pub(crate) password: String,
    pub(crate) client: ClientInfo,
    /// Bounds each request/response exchange; zero means [`DEFAULT_REQUEST_TIMEOUT`].
    pub(crate) request_timeout: Duration,
}

// Never print the password.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("login", &self.login)
            .field("password", &"<redacted>")
            .field("client", &self.client)
            .field("request_timeout", &self.request_timeout)
            .finish()
    }
}

/// Present in the RQ_LOGIN reply when flag bit 0 is set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct VersionInfo {
    /// Version text.
    pub text: String,
    /// First number after the text.
    pub a: i32,
    /// Second number after the text.
    pub b: i64,
}

/// The RQ_PWD reply (Go `session.Info`). The fields the DLL log identifies have accessors; the
/// unnamed bytes, integers and texts of the reply are recovered only by position (RE), so they
/// are kept private until their meaning is known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Info {
    /// The RQ_LOGIN version block, when present.
    pub(crate) version: Option<VersionInfo>,

    /// Unnamed byte 1.
    pub(crate) byte1: u8,
    /// Unnamed byte 2.
    pub(crate) byte2: u8,
    /// Unnamed byte 3.
    pub(crate) byte3: u8,
    /// The server's value, used when the client sets none (values below 300 are seconds,
    /// otherwise milliseconds).
    pub(crate) session_timeout: i32,
    /// Unnamed byte 4.
    pub(crate) byte4: u8,
    /// Unnamed byte 5.
    pub(crate) byte5: u8,
    /// Unnamed byte 6.
    pub(crate) byte6: u8,
    /// Unnamed byte 7.
    pub(crate) byte7: u8,
    /// Unnamed integer 1.
    pub(crate) int1: i32,

    // The following fields are optional in the reply.
    /// Bit 0 and bit 1 are stored separately by the DLL.
    pub(crate) flags: u8,
    /// Unnamed byte 8.
    pub(crate) byte8: u8,
    /// Non-zero logs "incorrect SUBBRK value".
    pub(crate) sub_broker: u8,
    /// Server text 1.
    pub(crate) text1: String,
    /// Unnamed byte 9.
    pub(crate) byte9: u8,
    /// Server text 2.
    pub(crate) text2: String,
    /// Server text 3.
    pub(crate) text3: String,
    /// Unnamed byte 10.
    pub(crate) byte10: u8,
    /// "UID#".
    pub(crate) uid: i32,
    /// Unnamed byte 11.
    pub(crate) byte11: u8,
    /// "SID#", reported as server_status id.
    pub(crate) sid: u8,
    /// Unnamed byte 12.
    pub(crate) byte12: u8,
    /// Unnamed byte 13.
    pub(crate) byte13: u8,
    /// "SYS#".
    pub(crate) sys_version: i32,
    /// "BLD#".
    pub(crate) build: i32,
    /// Unnamed byte 14.
    pub(crate) byte14: u8,
    /// Unnamed integer 2.
    pub(crate) int2: i32,
    /// Server text 4.
    pub(crate) text4: String,
    /// Server text 5.
    pub(crate) text5: String,
    /// Server text 6.
    pub(crate) text6: String,
    /// "PRO#", 62 when absent.
    pub(crate) protocol: u16,
    /// Days, "FORTS Date:".
    pub(crate) forts_date: i32,
    /// Server text 7.
    pub(crate) text7: String,
}

impl Info {
    /// The RQ_LOGIN version block, when present.
    pub fn version(&self) -> Option<&VersionInfo> {
        self.version.as_ref()
    }

    /// The raw server session timeout (the recovery window when the client sets none): values
    /// below 20 mean 20 s, below 300 seconds, otherwise milliseconds. See
    /// [`Client::session_timeout`](crate::Client::session_timeout) for the normalized value.
    pub fn session_timeout(&self) -> i32 {
        self.session_timeout
    }

    /// The flags byte; the DLL stores bit 0 and bit 1 separately.
    pub fn flags(&self) -> u8 {
        self.flags
    }

    /// The sub-broker byte (non-zero logs "incorrect SUBBRK value" in the DLL).
    pub fn sub_broker(&self) -> u8 {
        self.sub_broker
    }

    /// "UID#" of the DLL log.
    pub fn uid(&self) -> i32 {
        self.uid
    }

    /// "SID#" of the DLL log, the server id reported in `server_status`.
    pub fn sid(&self) -> u8 {
        self.sid
    }

    /// "SYS#" of the DLL log.
    pub fn sys_version(&self) -> i32 {
        self.sys_version
    }

    /// "BLD#" of the DLL log.
    pub fn build(&self) -> i32 {
        self.build
    }

    /// "PRO#" of the DLL log, the protocol version; 62 when the reply has no tail.
    pub fn protocol(&self) -> u16 {
        self.protocol
    }

    /// "FORTS Date:" of the DLL log, in days.
    pub fn forts_date(&self) -> i32 {
        self.forts_date
    }
}

/// Builds the login error of a status code; `message` is the server's own text, else the DLL
/// table text is used.
fn login_error(code: i32, message: String) -> Error {
    let text = if message.is_empty() {
        login_error_text(code).unwrap_or_default().to_owned()
    } else {
        message
    };
    Error::Login { code, text }
}

/// Lowercase hex of `b`, the Go `%x` of a byte slice.
fn hex(b: &[u8]) -> String {
    use fmt::Write;
    b.iter().fold(String::new(), |mut s, v| {
        let _ = write!(s, "{v:02x}");
        s
    })
}

/// An authenticated TRANSAQ connection. Requests are serialized by `&mut self`.
pub(crate) struct Conn<S> {
    pub(super) stream: S,
    pub(super) keys: Keys,
    pub(super) timeout: Duration,
    /// The server id from the RQ_PWD reply, compared on RQ_RELOGIN.
    pub(super) sid: u8,
    /// Counts the ordinary requests sent (63/64 excluded): RQ_RECOVER carries it as lastSeq.
    pub(super) seq: i32,
    /// The type of the last ordinary request; the RQ_RECOVER reply may carry it instead of 64.
    pub(super) last_type: u8,
    /// Types of requests that were written but whose wait gave up: the server still replies, in
    /// order, so the next exchange skips those replies before reading its own.
    pub(super) abandoned: Vec<u8>,
    /// A write failed or timed out part way: the server may hold a partial frame, so the
    /// stream is out of frame sync and no further request may be written on it. Requests fail
    /// with [`Error::Closed`] (a transport error, so `run` recovers) until a short recovery
    /// replaces the stream. Go has no such mark: there the next request would be written after
    /// the partial frame.
    pub(super) broken: bool,
    /// A failed relogin detached this connection (Go `c.conn = nil`): every request and every
    /// restore fails with [`Error::NotConnected`], which is not a transport error, so `run`
    /// ends instead of short-recovering a half-loaded session. Only a new connection (a
    /// successful `reconnect`) replaces it.
    pub(super) detached: bool,
}

/// A failed exchange that remembers whether the request frame was encoded and handed to the
/// stream. `write_attempted == false` means nothing left the process (Go: the plain errors of
/// `transactExchange`); `true` means the server may have seen the request.
pub(super) struct ExchangeFailure {
    pub(super) write_attempted: bool,
    pub(super) err: Error,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Conn<S> {
    /// Wraps a stream with the keys in effect before login.
    fn new(stream: S, timeout: Duration) -> Self {
        Conn {
            stream,
            keys: Keys::default_keys(),
            timeout,
            sid: 0,
            seq: 0,
            last_type: 0,
            abandoned: Vec::new(),
            broken: false,
            detached: false,
        }
    }

    /// A connection with the default keys, as after RQ_LOGIN (tests).
    #[cfg(test)]
    pub(crate) fn for_test(stream: S, timeout: Duration) -> Self {
        Conn::new(stream, timeout)
    }

    /// Runs RQ_LOGIN and RQ_PWD over an established stream and switches the connection to the
    /// issued session key.
    pub(crate) async fn login(stream: S, cfg: &Config) -> Result<(Conn<S>, Info)> {
        let timeout = if cfg.request_timeout.is_zero() {
            DEFAULT_REQUEST_TIMEOUT
        } else {
            cfg.request_timeout
        };
        let mut c = Conn::new(stream, timeout);

        let reply = c.request(RQ_LOGIN, &login_payload(&cfg.login)).await?;
        let (challenge, version) = parse_login_reply(&reply)?;

        let pw_key = Cipher::new(&password_key(&cfg.password))?;
        let payload = pwd_payload(&pw_key, &challenge, &cfg.client)?;
        let f = c.exchange(RQ_PWD, &payload).await?;
        // A refused login after the password check arrives as BYE with the reason code (S,
        // production: 04 for a login already connected).
        if f.kind() == wire::KIND_BYE
            && let Some(&code) = f.payload.first()
            && code != 0
        {
            return Err(login_error(i32::from(code), String::new()));
        }
        let reply = check_reply(f, RQ_PWD)?;
        let (mut info, key, sync) = parse_pwd_reply(&pw_key, &reply.payload)?;
        info.version = version;

        c.keys = Keys::new(&key, sync)?;
        c.sid = info.sid;
        Ok((c, info))
    }

    /// Sends one request and waits for its reply. A reply must carry kind 2 and the request
    /// type (FUN_180355d50); kind 3 is BYE. On timeout before any reply byte arrives, the
    /// request type is remembered so the late reply is skipped by the next exchange. A timeout
    /// after a partial frame marks the connection broken instead.
    pub(crate) async fn request(&mut self, typ: u8, payload: &[u8]) -> Result<Vec<u8>> {
        let f = self.exchange(typ, payload).await?;
        Ok(check_reply(f, typ)?.payload)
    }

    /// Like [`Conn::request`] but returns the whole reply frame (flags matter for RQ_MAIN).
    pub(crate) async fn request_frame(&mut self, typ: u8, payload: &[u8]) -> Result<Frame> {
        let f = self.exchange(typ, payload).await?;
        check_reply(f, typ)
    }

    /// Sends a request without waiting for a reply (RQ_LOGOUT).
    pub(crate) async fn send_only(&mut self, typ: u8, payload: &[u8]) -> Result<()> {
        let out = self.begin(typ, payload)?;
        let r = match tokio::time::timeout(self.timeout, write_all(&mut self.stream, &out)).await {
            Ok(r) => r,
            Err(_) => Err(Error::Timeout),
        };
        if r.is_err() {
            // The frame may be partly written.
            self.broken = true;
        }
        r
    }

    /// Counts and encodes one request.
    fn begin(&mut self, typ: u8, payload: &[u8]) -> Result<Vec<u8>> {
        if self.detached {
            return Err(Error::NotConnected);
        }
        if self.broken {
            return Err(Error::Closed);
        }
        // The DLL increments its send counter before every ordinary request; the recovery
        // requests 63/64 do not count (docs/protocol/connect.md).
        if typ != RQ_RELOGIN && typ != RQ_RECOVER {
            self.seq += 1;
            self.last_type = typ;
        }
        Ok(self.keys.encode(
            Direction::ClientToServer,
            &Frame {
                flags: wire::KIND_REQUEST,
                typ,
                payload: payload.to_vec(),
            },
        )?)
    }

    /// Sends a request and reads the next frame, without validating its kind or type.
    async fn exchange(&mut self, typ: u8, payload: &[u8]) -> Result<Frame> {
        self.exchange_tracked(typ, payload).await.map_err(|f| f.err)
    }

    /// [`Conn::exchange`] that reports whether the write was attempted for RQ_TRANSACT and
    /// marks the connection broken if its timeout interrupts a partially read frame.
    pub(super) async fn exchange_tracked(
        &mut self,
        typ: u8,
        payload: &[u8],
    ) -> std::result::Result<Frame, ExchangeFailure> {
        let out = self.begin(typ, payload).map_err(|err| ExchangeFailure {
            write_attempted: false,
            err,
        })?;
        let written = AtomicBool::new(false);
        let read_bytes = AtomicUsize::new(0);
        let Conn {
            stream,
            keys,
            abandoned,
            timeout,
            ..
        } = self;
        let run = async {
            write_all(stream, &out).await?;
            written.store(true, Ordering::Relaxed);
            read_reply(stream, keys, abandoned, &read_bytes).await
        };
        let err = match tokio::time::timeout(*timeout, run).await {
            Ok(Ok(f)) => return Ok(f),
            Ok(Err(e)) => {
                if !written.load(Ordering::Relaxed) {
                    // The write failed: the frame may be partly written.
                    self.broken = true;
                }
                e
            }
            Err(_) => {
                if !written.load(Ordering::Relaxed) {
                    // The timeout fired inside the write: the server may hold a partial
                    // frame, so the stream is out of frame sync.
                    self.broken = true;
                } else if read_bytes.load(Ordering::Relaxed) != 0 {
                    // A cancelled read cannot put a partially consumed frame back into the
                    // stream. The next exchange must recover on a fresh connection instead.
                    self.broken = true;
                    self.abandoned.clear();
                } else {
                    // No reply byte arrived: the complete late reply can still be skipped.
                    self.abandoned.push(typ);
                }
                Error::Timeout
            }
        };
        Err(ExchangeFailure {
            write_attempted: true,
            err,
        })
    }

    /// Replaces the per-exchange timeout. The client calls it after the RQ_PWD reply, when
    /// request_timeout is normalized against session_timeout (docs/protocol/connect.md:
    /// request_timeout >= session_timeout -> half).
    pub(crate) fn set_request_timeout(&mut self, d: Duration) {
        self.timeout = d;
    }

    /// The send counter value of the last ordinary request, the lastSeq RQ_RECOVER carries.
    pub(crate) fn last_seq(&self) -> i32 {
        self.seq
    }

    /// The type of the last ordinary request.
    pub(crate) fn last_type(&self) -> u8 {
        self.last_type
    }

    /// The server id from the RQ_PWD reply.
    #[cfg(test)]
    pub(crate) fn sid(&self) -> u8 {
        self.sid
    }

    /// Shuts the stream down and detaches the connection: later requests and restores fail
    /// with [`Error::NotConnected`].
    pub(crate) async fn detach(&mut self) -> Result<()> {
        self.detached = true;
        self.abandoned.clear();
        let _ = self.stream.shutdown().await;
        Ok(())
    }

    /// Closes the connection.
    pub(crate) async fn close(mut self) -> Result<()> {
        Ok(self.stream.shutdown().await?)
    }
}

pub(super) async fn write_all<S: AsyncWrite + Unpin>(stream: &mut S, out: &[u8]) -> Result<()> {
    stream.write_all(out).await?;
    stream.flush().await?;
    Ok(())
}

/// Reads the next frame, first skipping the replies of abandoned requests (replies come in
/// request order). A frame of another type means the abandoned reply will not come, so the
/// list is dropped and the frame kept.
async fn read_reply<S: AsyncRead + Unpin>(
    stream: &mut S,
    keys: &Keys,
    abandoned: &mut Vec<u8>,
    read_bytes: &AtomicUsize,
) -> Result<Frame> {
    loop {
        read_bytes.store(0, Ordering::Relaxed);
        let f = keys
            .decode_tracked(Direction::ServerToClient, stream, read_bytes)
            .await?;
        if abandoned.is_empty() || f.kind() != wire::KIND_REPLY {
            return Ok(f);
        }
        if f.typ == abandoned[0] {
            abandoned.remove(0);
            continue;
        }
        abandoned.clear();
        return Ok(f);
    }
}

/// Validates a reply frame: kind 2 with the request type; kind 3 is BYE.
fn check_reply(f: Frame, typ: u8) -> Result<Frame> {
    if f.kind() == wire::KIND_BYE {
        return Err(Error::Bye {
            reason: hex(&f.payload),
        });
    }
    if f.kind() != wire::KIND_REPLY || f.typ != typ {
        return Err(Error::Protocol(format!(
            "incorrect server response: flags {:#x} type {:#x}",
            f.flags, f.typ
        )));
    }
    Ok(f)
}

/// Builds RQ_LOGIN: C:'x' W:78 W:1 W:540 Z12:login W:65512.
pub(crate) fn login_payload(login: &str) -> Vec<u8> {
    let mut w = Writer::new();
    w.byte(LOGIN_MAGIC);
    w.uint16(PROTOCOL_VERSION);
    w.uint16(LOGIN_WORD2);
    w.uint16(LOGIN_WORD3);
    w.string(login, MAX_LOGIN);
    w.uint16(wire::CLIENT_BUFFER_SIZE as u16);
    w.into_bytes()
}

fn parse_login_reply(p: &[u8]) -> Result<(Vec<u8>, Option<VersionInfo>)> {
    let mut r = Reader::new(p);
    let flags = r.byte()?;
    if flags & LOGIN_REJECTED_4 != 0 {
        return Err(login_error(0xc, String::new()));
    }
    if flags & LOGIN_REJECTED_8 != 0 {
        return Err(login_error(0xd, String::new()));
    }
    let n = r.byte()?;
    let challenge = r.raw(usize::from(n))?.to_vec();
    let mut version = None;
    if flags & LOGIN_HAS_VERSION != 0 {
        let block = |r: &mut Reader<'_>| -> std::result::Result<VersionInfo, wire::Error> {
            Ok(VersionInfo {
                text: cp1251(r.string_bytes(0x20)?),
                a: r.int32()?,
                b: i64::from(r.int32()?),
            })
        };
        version = Some(block(&mut r).map_err(|e| Error::Protocol(format!("version block: {e}")))?);
    }
    Ok((challenge, version))
}

/// Builds RQ_PWD: the challenge encrypted with GOST gamma under the password key, then host
/// strings, hardware id, addresses, 0 and a trailer.
pub(crate) fn pwd_payload(pw_key: &Cipher, challenge: &[u8], ci: &ClientInfo) -> Result<Vec<u8>> {
    if ci.addresses.len() > MAX_ADDRESSES {
        return Err(Error::InvalidArgument(format!(
            "at most {MAX_ADDRESSES} addresses"
        )));
    }
    let mut proof = challenge.to_vec();
    pw_key.gamma(DEFAULT_SYNC, &mut proof);

    let mut w = Writer::new();
    w.raw(&proof);
    w.string(&ci.computer_name, MAX_COMPUTER_NAME);
    w.string(&ci.user_name, MAX_USER_NAME);
    w.string(&ci.os, MAX_OS_NAME);
    w.int64(ci.hardware_id);
    for &a in &ci.addresses {
        if a == 0 {
            break;
        }
        w.int32(a);
    }
    w.int32(0);
    w.byte(ci.trailer);
    Ok(w.into_bytes())
}

#[allow(clippy::field_reassign_with_default)]
fn parse_pwd_reply(pw_key: &Cipher, p: &[u8]) -> Result<(Info, Vec<u8>, [u8; SYNC_SIZE])> {
    let mut r = Reader::new(p);
    let status = r.byte()?;
    if status != 0 {
        let mut message = String::new();
        if status == PWD_STATUS_MESSAGE
            && let Ok(b) = r.string_bytes(0x103)
        {
            message = cp1251(b);
        }
        return Err(login_error(i32::from(status), message));
    }

    let enc_key = r.raw(KEY_SIZE)?;
    let enc_sync = r.raw(SYNC_SIZE)?;
    let mut key = enc_key.to_vec();
    pw_key.cfb_decrypt(DEFAULT_SYNC, &mut key);
    let mut sync = [0u8; SYNC_SIZE];
    sync.copy_from_slice(enc_sync);
    pw_key.cfb_decrypt(DEFAULT_SYNC, &mut sync);

    let body = |e: wire::Error| Error::Protocol(format!("reply body: {e}"));
    let mut info = Info::default();
    info.byte1 = r.byte().map_err(body)?;
    info.byte2 = r.byte().map_err(body)?;
    info.byte3 = r.byte().map_err(body)?;
    info.session_timeout = r.int32().map_err(body)?;
    info.byte4 = r.byte().map_err(body)?;
    info.byte5 = r.byte().map_err(body)?;
    info.byte6 = r.byte().map_err(body)?;
    info.byte7 = r.byte().map_err(body)?;
    info.int1 = r.int32().map_err(body)?;

    // The DLL ignores failures from here on and keeps defaults; a failed string read does not
    // advance the position, and the following reads are still attempted.
    info.protocol = 62;
    macro_rules! opt {
        ($dst:expr, $read:expr) => {
            if let Ok(v) = $read {
                $dst = v;
            }
        };
    }
    opt!(info.flags, r.byte());
    opt!(info.byte8, r.byte());
    opt!(info.sub_broker, r.byte());
    opt!(info.text1, r.string_bytes(0x81).map(cp1251));
    opt!(info.byte9, r.byte());
    opt!(info.text2, r.string_bytes(0x41).map(cp1251));
    opt!(info.text3, r.string_bytes(0xd).map(cp1251));
    opt!(info.byte10, r.byte());
    opt!(info.uid, r.int32());
    opt!(info.byte11, r.byte());
    opt!(info.sid, r.byte());
    opt!(info.byte12, r.byte());
    opt!(info.byte13, r.byte());
    opt!(info.sys_version, r.int32());
    opt!(info.build, r.int32());
    opt!(info.byte14, r.byte());
    opt!(info.int2, r.int32());
    opt!(info.text4, r.string_bytes(0xf).map(cp1251));
    opt!(info.text5, r.string_bytes(0x80).map(cp1251));
    opt!(info.text6, r.string_bytes(0x40).map(cp1251));
    opt!(info.protocol, r.uint16());
    opt!(info.forts_date, r.int32());
    opt!(info.text7, r.string_bytes(0xf).map(cp1251));
    Ok((info, key, sync))
}

#[cfg(test)]
mod tests;
