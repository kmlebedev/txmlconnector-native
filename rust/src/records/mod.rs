//! Port of `native/records/records.go`: decodes the binary TRANSAQ records
//! carried by RQ_MAIN and the RQ_STARTUP reply into typed data. It does not
//! depend on the XML layer; the domain types live in [`crate::model`].
//!
//! The splitter needs the unsized-record walkers of option, tick, message and
//! news records; those live in the files named after their Go sources and are
//! extended by the later `records` tasks with the full decoders.
// Items below are consumed by later tasks (session, client, the remaining
// records files): the tag constants, `Record`, `records`, `trade_date`,
// `SecNew`, `Catalog`, `TradeDedup` and the parse functions.
#![allow(dead_code)]

mod alltrade;
mod candles;
mod catalog;
mod client;
mod clienttrade;
mod limits;
mod margin;
mod margintemplate;
mod message;
mod misc;
mod news;
mod options;
mod order;
mod portfolio;
mod positions;
mod quotation;
mod quote;
mod rps;
mod secinfo;
mod secparam;
mod security;
mod server_message;
mod startup;
mod stoporder;
mod ticks;
mod timezone;
mod xml_tables;

#[allow(unused_imports)]
pub(crate) use alltrade::{TradeDedup, parse_all_trade};
#[allow(unused_imports)]
pub(crate) use catalog::Catalog;
#[allow(unused_imports)]
pub(crate) use client::{
    ClientAsset, ClientNew, client_type_name, currency_name, parse_client_asset, parse_client_new,
    parse_overnight, parse_union_category,
};
#[allow(unused_imports)]
pub(crate) use margintemplate::parse_margin_template;
#[allow(unused_imports)]
pub(crate) use security::{Pit, SecNew, parse_sec_new};
#[allow(unused_imports)]
pub(crate) use startup::{SharedStartup, cp1251, parse_startup};
#[allow(unused_imports)]
pub(crate) use timezone::time_zone_name;

// The record parsers and tags the client event layer dispatches on.
#[allow(unused_imports)]
pub(crate) use candles::{Candles as CandlesRecord, combine_candles, parse_candles};
#[allow(unused_imports)]
pub(crate) use clienttrade::parse_client_trade;
#[allow(unused_imports)]
pub(crate) use limits::parse_client_limits;
#[allow(unused_imports)]
pub(crate) use margin::{parse_sec_mkt_permit, parse_sec_rate};
#[allow(unused_imports)]
pub(crate) use message::{TAG_MESSAGE, parse_rmsg};
#[allow(unused_imports)]
pub(crate) use news::{
    NewsHeaderRecord, TAG_NEWS, TAG_NEWS_UPLOAD, parse_news_header, parse_news_upload,
    unpack_news_body,
};
#[allow(unused_imports)]
pub(crate) use options::{
    TAG_END_OF_FAMILIES, TAG_END_OF_FAMILY, TAG_FAMILY, TAG_STRIKES, parse_end_of_families,
    parse_end_of_family, parse_family, parse_strikes,
};
#[allow(unused_imports)]
pub(crate) use order::{OrderNew, parse_order_modify, parse_order_new};
#[allow(unused_imports)]
pub(crate) use positions::parse_client_holdings;
#[allow(unused_imports)]
pub(crate) use quotation::parse_quotation;
#[allow(unused_imports)]
pub(crate) use quote::parse_quotes;
#[allow(unused_imports)]
pub(crate) use secinfo::{SecSpec, parse_sec_spec};
#[allow(unused_imports)]
pub(crate) use secparam::parse_sec_param;
#[allow(unused_imports)]
pub(crate) use stoporder::parse_stop_order;
#[allow(unused_imports)]
pub(crate) use ticks::{TAG_TICK, parse_tick_record, parse_ticks_reply};

#[cfg(test)]
mod golden_tests;
#[cfg(test)]
mod robust_tests;

use crate::wire;

/// R_ALLTRADE ("NEW_MTRADE" in DLL messages); RQ_MAIN dispatcher FUN_18038d7d0, the switch value is tag-1.
pub(crate) const TAG_ALL_TRADE: u8 = 0x08;
/// R_SEC_RATE: W secid, L value.
pub(crate) const TAG_SEC_RATE: u8 = 0x0a;
/// R_SEC_NEW.
pub(crate) const TAG_SEC_NEW: u8 = 0x28;
/// R_DATE.
pub(crate) const TAG_DATE: u8 = 0x3d;
/// R_SEC_PARAM.
pub(crate) const TAG_SEC_PARAM: u8 = 0x5e;
/// R_WRAPPER.
pub(crate) const TAG_WRAPPER: u8 = 0x5f;
/// R_DOUBLELEG.
pub(crate) const TAG_DOUBLE_LEG: u8 = 0x66;

// Tags declared in the Go files of the later records tasks; the splitter
// needs them now.
pub(crate) const TAG_CLIENT_NEW: u8 = 0x02; // R_CLN_NEW, sized
pub(crate) const TAG_OVERNIGHT: u8 = 0x18; // R_OVERNIGHT, one byte
pub(crate) const TAG_CLIENT_ASSET: u8 = 0x3b; // R_CLIENT_ASSET, sized
pub(crate) const TAG_UNION: u8 = 0x68; // R_UNION
pub(crate) const TAG_ORDER_NEW: u8 = 0x03;
pub(crate) const TAG_ORDER_MODIFY: u8 = 0x10;
pub(crate) const TAG_CLIENT_TRADE: u8 = 0x04;
pub(crate) const TAG_STOP_ORDER: u8 = 0x54;
pub(crate) const TAG_CANDLES: u8 = 0x09;
pub(crate) const TAG_QUOTATION: u8 = 0x06;
pub(crate) const TAG_QUOTES: u8 = 0x07;
pub(crate) const TAG_SEC_MKT_PERMIT: u8 = 0x0e;
/// R_BOARD, unsized (FUN_180395b40).
pub(crate) const TAG_BOARD: u8 = 0x34;
/// R_FORTS_SESSION.
pub(crate) const TAG_FORTS_SESSION: u8 = 0x6b;
/// R_EDP_RATE (also nested inside R_WRAPPER).
pub(crate) const TAG_EDP_RATE: u8 = 0x6e;
/// AmBOOK.
pub(crate) const TAG_AM_BOOK: u8 = 0x5c;
/// R_SYSPARAMS: L size + size-byte blob.
pub(crate) const TAG_SYS_PARAMS: u8 = 0x5b;
/// Empty state record (dispatcher case 4).
pub(crate) const TAG_STATE: u8 = 0x05;
/// ReadICA, one-byte size.
pub(crate) const TAG_READ_ICA: u8 = 0x7c;

/// Tags that carry a big-endian u16 body size right after the tag (FUN_1801bdf00), so they can be skipped without decoding.
pub(crate) const SIZED_TAGS: &[(u8, &str)] = &[
    (0x02, "R_CLN_NEW"),
    (0x03, "R_ORD_NEW"),
    (0x04, "R_TRD"),
    (0x08, "R_ALLTRADE"),
    (0x10, "R_ORD_MODIFY"),
    (0x28, "R_SEC_NEW"),
    (0x3a, "R_ORD_RENEW"),
    (0x3b, "R_CLIENT_ASSET"),
    (0x54, "R_STOP"),
    (0x5e, "R_SEC_PARAM"),
    (0x5f, "R_WRAPPER"),
    (0x66, "R_DOUBLELEG"),
];

/// Security attribute updates handled by FUN_1803c1360: W secid followed by one byte (R_SEC_ZALOG, R_SEC_OBLIG, R_SEC_ONOFF, 0x0e).
pub(crate) const ATTR_TAGS: &[(u8, &str)] = &[
    (0x0b, "R_SEC_ZALOG"),
    (0x0c, "R_SEC_OBLIG"),
    (0x0d, "R_SEC_ONOFF"),
    (0x0e, "R_SEC_0E"),
];

fn tag_name(table: &'static [(u8, &'static str)], tag: u8) -> Option<&'static str> {
    table.iter().find(|(t, _)| *t == tag).map(|(_, n)| *n)
}

fn sized_tag(tag: u8) -> Option<&'static str> {
    tag_name(SIZED_TAGS, tag)
}

pub(crate) fn attr_tag(tag: u8) -> Option<&'static str> {
    tag_name(ATTR_TAGS, tag)
}

/// One RQ_MAIN event record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) tag: u8,
    /// The sized record body, or for R_DATE the packed value bytes.
    pub(crate) body: Vec<u8>,
}

/// Errors of the record splitter and decoders.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum RecordsError {
    /// A record without a size prefix whose layout is not implemented; the rest of the payload cannot be split without it.
    /// With an empty `detail` this is Go's `*UnknownRecordError` (the splitter keeps what was
    /// parsed before `offset`). A non-empty `detail` is Go's plain `fmt.Errorf("%w: detail",
    /// ErrUnknownRecord)`: it is only `errors.Is(ErrUnknownRecord)`, carries no usable offset
    /// and is propagated by every caller instead of being recovered from.
    #[error("{}", unknown_text(*.tag, *.offset, .detail))]
    Unknown {
        tag: u8,
        offset: usize,
        detail: String,
    },
    /// A truncated or inconsistent record.
    #[error("{0}")]
    Malformed(String),
}

fn unknown_text(tag: u8, offset: usize, detail: &str) -> String {
    if detail.is_empty() {
        format!("records: record layout not implemented: tag {tag:#04x} at offset {offset}")
    } else {
        format!("records: record layout not implemented: {detail}")
    }
}

impl RecordsError {
    /// An unknown-layout error without detail.
    pub(crate) fn unknown(tag: u8, offset: usize) -> Self {
        RecordsError::Unknown {
            tag,
            offset,
            detail: String::new(),
        }
    }
}

pub(crate) type Result<T> = std::result::Result<T, RecordsError>;

/// Wraps a wire error with the record context, like `fmt.Errorf("%s: %w")`.
pub(crate) fn malformed(ctx: &str, e: wire::Error) -> RecordsError {
    RecordsError::Malformed(format!("{ctx}: {e}"))
}

/// Reads a NUL-terminated C-string of at most `max` bytes; the wire field is
/// not padded, so the NUL is part of the stream and the next field starts
/// right after it. The terminator may be the (max+1)-th byte of the field.
pub(crate) fn read_c_string(r: &mut wire::Reader<'_>, max: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(max.min(64));
    for i in 0..=max {
        let b = r
            .byte()
            .map_err(|e| RecordsError::Malformed(format!("C-string: {e}")))?;
        if b == 0 {
            return Ok(out);
        }
        if i == max {
            break;
        }
        out.push(b);
    }
    Err(RecordsError::Malformed(format!(
        "C-string longer than {max} bytes without NUL"
    )))
}

/// Reads a C-string like [`read_c_string`] and decodes it from cp1251 (R8/R11);
/// `ctx` names the field in the error, like `fmt.Errorf("%s: %w")`.
pub(crate) fn read_c_text(r: &mut wire::Reader<'_>, max: usize, ctx: &str) -> Result<String> {
    read_c_string(r, max)
        .map(|b| startup::cp1251(&b))
        .map_err(|e| RecordsError::Malformed(format!("{ctx}: {e}")))
}

/// Splits an RQ_MAIN reply payload. R_WRAPPER bodies are read and flattened:
/// their nested records are yielded in place. On a record whose layout is not
/// implemented it returns the records before it and the error; the records
/// before an error are always returned.
pub(crate) fn records(p: &[u8]) -> (Vec<Record>, Option<RecordsError>) {
    split(p, false)
}

/// Splits `p`; `bounded` is set for an R_WRAPPER body, whose known end lets
/// records read their optional trailing fields like the DLL (FUN_1801be120).
fn split(p: &[u8], bounded: bool) -> (Vec<Record>, Option<RecordsError>) {
    let mut out = Vec::new();
    let err = split_into(p, bounded, &mut out).err();
    (out, err)
}

fn split_into(p: &[u8], bounded: bool, out: &mut Vec<Record>) -> Result<()> {
    let mut r = wire::Reader::new(p);
    // The offset right after the bytes consumed so far.
    macro_rules! pos {
        () => {
            p.len() - r.len()
        };
    }
    while r.len() > 0 {
        let tag = r.byte().unwrap_or(0);
        if let Some(name) = sized_tag(tag) {
            let n = r
                .uint16()
                .map_err(|e| malformed(&format!("{name} size"), e))?;
            let body = r
                .raw(usize::from(n))
                .map_err(|e| malformed(&format!("{name} body"), e))?;
            if tag == TAG_WRAPPER {
                // The wrapper body carries nested records the DLL reads in
                // place (for example R_EDP_RATE 0x6e). The body length is
                // known, so a nested record without a recovered layout is
                // skipped up to the wrapper end and surfaced as its own
                // Record instead of being swallowed silently; the outer
                // stream stays aligned.
                let (nested, err) = split(body, true);
                match err {
                    None => out.extend(nested),
                    Some(RecordsError::Unknown {
                        tag: utag,
                        offset,
                        detail,
                    }) if detail.is_empty() => {
                        let parsed = &body[..offset.min(body.len())];
                        if !parsed.is_empty() {
                            let (inner, inner_err) = records(parsed);
                            if inner_err.is_none() {
                                out.extend(inner);
                            }
                        }
                        out.push(Record {
                            tag: utag,
                            body: body[offset.min(body.len())..].to_vec(),
                        });
                    }
                    Some(e) => return Err(e),
                }
                continue;
            }
            out.push(Record {
                tag,
                body: body.to_vec(),
            });
            continue;
        }
        if let Some(name) = attr_tag(tag) {
            let body = r.raw(3).map_err(|e| malformed(name, e))?;
            out.push(Record {
                tag,
                body: body.to_vec(),
            });
            continue;
        }
        match tag {
            TAG_DATE => {
                let start = pos!();
                // FUN_1801bd960: 32-bit, sign-extended.
                r.int32().map_err(|e| malformed("R_DATE", e))?;
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            options::TAG_FAMILY
            | options::TAG_END_OF_FAMILY
            | options::TAG_END_OF_FAMILIES
            | options::TAG_STRIKES => {
                let start = pos!();
                options::skip_option_record(tag, &mut r)?;
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            ticks::TAG_TICK => {
                // 0x5a TICK: unsized loop of tick records until 0xffff (S/D).
                let start = pos!();
                ticks::skip_tick_record(&mut r)?;
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            message::TAG_SERVER_MESSAGE => {
                // R_RES 0x0f: B trn_type, B trr_status, Z512 CP1251 text up to
                // NUL, packed-L transactionid (RE-2 task-68). Observed types
                // 1/2 end here; any other type/status=4 tail is not recovered
                // (I) -> UnknownRecord.
                let start = pos!();
                let trn_type = r.byte().map_err(|e| malformed("R_RES type", e))?;
                let trr_status = r.byte().map_err(|e| malformed("R_RES status", e))?;
                read_c_string(&mut r, 512)
                    .map_err(|e| RecordsError::Malformed(format!("R_RES text: {e}")))?;
                r.int64().map_err(|e| malformed("R_RES transactionid", e))?;
                if (trn_type != 1 && trn_type != 2) || trr_status == 4 {
                    return Err(RecordsError::unknown(tag, start));
                }
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            TAG_READ_ICA => {
                // One-byte size (D: FUN_1803983e0 reads FUN_1801bdf00(r,0,1); S).
                let n = r.byte().map_err(|e| malformed("ReadICA size", e))?;
                let body = r
                    .raw(usize::from(n))
                    .map_err(|e| malformed("ReadICA body", e))?;
                out.push(Record {
                    tag,
                    body: body.to_vec(),
                });
            }
            TAG_BOARD => {
                // Unsized (D: FUN_180395b40, param_3=0): W id, B, Z7, Z30, W,
                // B, Z8, B, B.
                let start = pos!();
                skip_board(&mut r)?;
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            message::TAG_MESSAGE => {
                // 0x01 R_MSG is unsized with variable C-strings (messages.md).
                let start = pos!();
                message::skip_message(&mut r)?;
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            news::TAG_NEWS | news::TAG_NEWS_UPLOAD => {
                // 0x35/0x36 are unsized with variable C-strings: walk the
                // fields to find the record end (news.md, D/O).
                let start = pos!();
                news::skip_news(tag, &mut r)?;
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            TAG_SEC_RATE => {
                let start = pos!();
                r.uint16().map_err(|e| malformed("R_SEC_RATE", e))?;
                // The value is a packed L that can need the full 8-byte wide
                // form (count 7); read it with int64 exactly like
                // ParseSecRate.
                r.int64().map_err(|e| malformed("R_SEC_RATE", e))?;
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            TAG_OVERNIGHT => {
                let body = r.raw(1).map_err(|e| malformed("R_OVERNIGHT", e))?;
                out.push(Record {
                    tag,
                    body: body.to_vec(),
                });
            }
            0x62 | 0x67 => {
                // ReadMarCat/ReadUnicat: two state bytes, no callbacks (RE-1).
                let body = r
                    .raw(2)
                    .map_err(|e| malformed(&format!("record {tag:#04x}"), e))?;
                out.push(Record {
                    tag,
                    body: body.to_vec(),
                });
            }
            TAG_CANDLES => {
                // R_HISTORY is not length-delimited: its last packed value is
                // the status, so the splitter expects one record at the start
                // of the payload (the DLL sends each history part in its own
                // reply; several records in one payload would be ambiguous — I).
                let start = pos!();
                let n = history_len(&p[start..])?;
                r.raw(n).map_err(|e| malformed("R_HISTORY body", e))?;
                if r.len() > 0 {
                    // R_HISTORY is not length-delimited: silent consumption of
                    // the bytes after the status would hide a second record or
                    // a desynchronised stream, so report it instead (I; the
                    // DLL sends every history part in its own reply).
                    return Err(RecordsError::Malformed(format!(
                        "R_HISTORY: {} trailing bytes after the status: an unsized record cannot be split",
                        r.len()
                    )));
                }
                out.push(Record {
                    tag,
                    body: p[start..start + n].to_vec(),
                });
            }
            TAG_UNION => {
                let start = pos!();
                r.int64().map_err(|e| malformed("R_UNION id", e))?;
                r.string_bytes(20)
                    .map_err(|e| malformed("R_UNION name", e))?;
                r.string_bytes(32)
                    .map_err(|e| malformed("R_UNION category", e))?;
                r.byte().map_err(|e| malformed("R_UNION unicat", e))?;
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            TAG_QUOTES => {
                let start = pos!();
                r.uint16().map_err(|e| malformed("R_QUOTES secid", e))?;
                r.uint16().map_err(|e| malformed("R_QUOTES board", e))?;
                loop {
                    let side = r.byte().map_err(|e| malformed("R_QUOTES side", e))?;
                    if side == 0xff {
                        break;
                    }
                    r.int32()
                        .map_err(|e| malformed("R_QUOTES price delta", e))?;
                    r.int32().map_err(|e| malformed("R_QUOTES quantity", e))?;
                }
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            TAG_FORTS_SESSION => {
                let start = pos!();
                r.int32().map_err(|e| malformed("R_FORTS_SESSION", e))?;
                // Optional B when bytes remain before the boundary (D; S: the
                // production load sends 5f 0005 6b <L> 04).
                if bounded && r.len() > 0 {
                    let _ = r.byte();
                }
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            TAG_EDP_RATE => {
                let start = pos!();
                r.string_bytes(4).map_err(|e| malformed("R_EDP_RATE", e))?;
                r.string_bytes(25).map_err(|e| malformed("R_EDP_RATE", e))?;
                r.byte().map_err(|e| malformed("R_EDP_RATE", e))?;
                r.int32().map_err(|e| malformed("R_EDP_RATE", e))?;
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            TAG_AM_BOOK => {
                // W secid then a {B flags, 0xff end, conditional B/L/L/Z4/L}
                // loop (RE-1 FUN_1803bea70; the live r10 body is 20 86 ff = an
                // empty book). Flags bits: 1=<B>, 2=<L>, 4=<L>, 8=<Z4>, 16=<L> (I).
                let start = pos!();
                r.uint16().map_err(|e| malformed("AmBOOK secid", e))?;
                loop {
                    let flags = r.byte().map_err(|e| malformed("AmBOOK flags", e))?;
                    if flags == 0xff {
                        break;
                    }
                    if flags & !0x1f != 0 {
                        return Err(RecordsError::Malformed(format!(
                            "AmBOOK: unsupported flags {flags:#04x}"
                        )));
                    }
                    if flags & 0x01 != 0 {
                        r.byte().map_err(|e| malformed("AmBOOK byte", e))?;
                    }
                    if flags & 0x02 != 0 {
                        r.int32().map_err(|e| malformed("AmBOOK int1", e))?;
                    }
                    if flags & 0x04 != 0 {
                        r.int32().map_err(|e| malformed("AmBOOK int2", e))?;
                    }
                    if flags & 0x08 != 0 {
                        r.string_bytes(4).map_err(|e| malformed("AmBOOK text", e))?;
                    }
                    if flags & 0x10 != 0 {
                        r.int32().map_err(|e| malformed("AmBOOK int3", e))?;
                    }
                }
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            TAG_QUOTATION => {
                let start = pos!();
                r.uint16().map_err(|e| malformed("R_QUOTATION secid", e))?;
                r.uint16().map_err(|e| malformed("R_QUOTATION board", e))?;
                let mask = r.int64().map_err(|e| malformed("R_QUOTATION mask", e))?;
                for _ in 0..(mask as u64).count_ones() {
                    r.int32().map_err(|e| malformed("R_QUOTATION value", e))?;
                }
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            0x69 => {
                // ReadURTUpdate: bytes up to and including 0xff (RE-1); state
                // only. Without the terminator the rest of the payload cannot
                // be split, so this is an unknown-layout record, not a silent
                // swallow.
                let start = pos!();
                let mut terminated = false;
                while r.len() > 0 {
                    let b = r.byte().map_err(|e| malformed("record 0x69", e))?;
                    if b == 0xff {
                        terminated = true;
                        break;
                    }
                }
                if !terminated {
                    return Err(RecordsError::unknown(tag, start));
                }
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            TAG_SYS_PARAMS => {
                // R_SYSPARAMS: L size followed by size bytes of the serialized
                // parameter dictionary (RE-1 FUN_18035bbb0; the blob format is
                // I, only its length is needed to stay aligned).
                let start = pos!();
                let size = r.int32().map_err(|e| malformed("R_SYSPARAMS size", e))?;
                if size < 0 || size as usize > r.len() {
                    return Err(RecordsError::Malformed(format!(
                        "R_SYSPARAMS size {size} exceeds the payload ({} bytes left)",
                        r.len()
                    )));
                }
                r.raw(size as usize)
                    .map_err(|e| malformed("R_SYSPARAMS blob", e))?;
                out.push(Record {
                    tag,
                    body: p[start..pos!()].to_vec(),
                });
            }
            TAG_STATE => {
                // 0x05 is an empty state record (dispatcher case 4).
                out.push(Record {
                    tag,
                    body: Vec::new(),
                });
            }
            _ => {
                return Err(RecordsError::unknown(tag, pos!() - 1));
            }
        }
    }
    Ok(())
}

/// Walks one R_HISTORY record at the start of `p` and returns its length: W,W,B,B,
/// then candles until only the packed status is left.
fn history_len(p: &[u8]) -> Result<usize> {
    let mut c = wire::Reader::new(p);
    let hist = |e| malformed("R_HISTORY", e);
    c.uint16().map_err(hist)?;
    c.uint16().map_err(hist)?;
    c.byte().map_err(hist)?;
    let flag = c.byte().map_err(hist)?;
    let unsized_err = |e: wire::Error| {
        // The record is unsized: data after its status cannot be split from
        // the next record, so make it an explicit diagnostic
        // (docs/protocol/history.md; the DLL sends every part in its own
        // reply).
        malformed(
            "R_HISTORY: unexpected data after the record status (unsized record)",
            e,
        )
    };
    while c.len() > 0 {
        if c.len() <= 5 {
            c.int32().map_err(unsized_err)?;
            break;
        }
        for _ in 0..7 {
            c.int32().map_err(unsized_err)?;
        }
        if flag != 0 {
            c.int32()
                .map_err(|e| malformed("R_HISTORY openinterest", e))?;
        }
    }
    Ok(p.len() - c.len())
}

/// The single tag -> typed-parser dispatch, mirroring the Go `registerDecoder`
/// tables (`native/events*.go`, `client_accounts.go`) plus the catalog and
/// startup-only records that the Go client reads inside `native/records`.
///
/// It runs the typed parser for `tag` on `body` (and, where one exists, the
/// event builder with `cat`, so catalog lookups on parsed data are exercised
/// too) and discards the value: the point is the error/no-error outcome. Tags
/// that the splitter yields but that have no typed parser (state, board,
/// ReadICA, system parameters, attribute bytes other than R_SEC_MKT_PERMIT,
/// the two state-byte records, ReadURTUpdate, R_DOUBLELEG) succeed trivially.
/// Later tasks building events reuse this tag -> parser mapping.
pub(crate) fn parse_any(
    tag: u8,
    body: &[u8],
    cat: Option<&Catalog>,
) -> std::result::Result<(), RecordsError> {
    match tag {
        message::TAG_MESSAGE => {
            message::parse_rmsg(body)?;
        }
        message::TAG_SERVER_MESSAGE => {
            server_message::parse_server_message(body)?;
        }
        TAG_CLIENT_NEW => {
            client::parse_client_new(body)?;
        }
        TAG_CLIENT_ASSET => {
            client::parse_client_asset(body)?;
        }
        TAG_OVERNIGHT => {
            client::parse_overnight(body)?;
        }
        TAG_UNION => {
            client::parse_union(body)?;
            client::parse_union_category(body)?;
        }
        TAG_ORDER_NEW => {
            order::parse_order_new(body)?;
        }
        TAG_ORDER_MODIFY => {
            order::parse_order_modify(body)?;
        }
        TAG_CLIENT_TRADE => {
            clienttrade::parse_client_trade(body)?.event(cat);
        }
        TAG_STOP_ORDER => {
            stoporder::parse_stop_order(body)?.event(cat);
        }
        TAG_CANDLES => {
            let c = candles::parse_candles(body)?;
            c.event(cat, 0);
            candles::combine_candles(&[c.clone(), c], cat, 0);
        }
        TAG_QUOTATION => {
            quotation::parse_quotation(body)?.event(cat);
        }
        TAG_QUOTES => {
            quote::parse_quotes(body)?.event(cat);
        }
        TAG_SEC_MKT_PERMIT => {
            margin::parse_sec_mkt_permit(body)?;
        }
        TAG_SEC_RATE => {
            margin::parse_sec_rate(body)?;
        }
        TAG_ALL_TRADE => {
            let a = alltrade::parse_all_trade(body)?;
            if let Some(cat) = cat {
                cat.trade(&a, 0);
            }
        }
        TAG_SEC_NEW => {
            parse_sec_new(body)?;
        }
        TAG_DATE => {
            trade_date(&Record {
                tag,
                body: body.to_vec(),
            })?;
        }
        TAG_SEC_PARAM => {
            let p = secparam::parse_sec_param(body)?;
            if let Some(sec) = cat.and_then(|c| c.security(p.sec_id)) {
                p.sec_info_update(sec);
            }
        }
        news::TAG_NEWS => {
            news::parse_news_header(body)?;
        }
        news::TAG_NEWS_UPLOAD => {
            news::parse_news_upload(body)?;
        }
        ticks::TAG_TICK => {
            ticks::parse_tick_record(body)?;
        }
        TAG_EDP_RATE => {
            misc::parse_edp_rate(body)?;
        }
        TAG_AM_BOOK => {
            misc::parse_am_book(body)?;
        }
        TAG_FORTS_SESSION => {
            misc::parse_forts_session(body)?;
        }
        options::TAG_FAMILY => {
            options::parse_family(body)?;
        }
        options::TAG_END_OF_FAMILIES => {
            options::parse_end_of_families(body)?;
        }
        options::TAG_END_OF_FAMILY => {
            options::parse_end_of_family(body)?;
        }
        options::TAG_STRIKES => {
            options::parse_strikes(body)?;
        }
        _ => {}
    }
    Ok(())
}

/// Decodes an R_DATE body: seconds since the Unix epoch at 00:00 of the trading day (logged by the DLL as days, "R_DATE:20760").
pub(crate) fn trade_date(rec: &Record) -> Result<i64> {
    let v = wire::Reader::new(&rec.body)
        .int32()
        .map_err(|e| malformed("R_DATE", e))?;
    Ok(i64::from(v))
}

fn skip_board(r: &mut wire::Reader<'_>) -> Result<()> {
    let b = |e| malformed("R_BOARD", e);
    let cs = |e: RecordsError| RecordsError::Malformed(format!("R_BOARD: {e}"));
    r.uint16().map_err(b)?;
    r.byte().map_err(b)?;
    read_c_string(r, 7).map_err(cs)?;
    read_c_string(r, 0x1e).map_err(cs)?;
    r.uint16().map_err(b)?;
    r.byte().map_err(b)?;
    read_c_string(r, 8).map_err(cs)?;
    r.byte().map_err(b)?;
    r.byte().map_err(b)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Writer;

    #[test]
    fn records_stops_at_unknown_layout() {
        let (_, err) = records(&[0x21, 0, 0]);
        let err = err.expect("error");
        assert!(err.to_string().contains("0x21"), "err = {err}");
        assert!(
            matches!(err, RecordsError::Unknown { tag: 0x21, .. }),
            "err = {err:?}, want Unknown for 0x21"
        );
    }

    // After subscribing, RQ_MAIN replies interleave security attribute updates
    // (R_SEC_RATE, 0x0a) with sized records; the splitter must not stop at them.
    #[test]
    fn records_attribute_updates() {
        let mut w = Writer::new();
        w.byte(TAG_SEC_RATE);
        w.uint16(0x1e16);
        w.int32(5380);
        w.raw(&[0x0d, 0x00, 0x1a, 0x01]);
        w.raw(&[TAG_ALL_TRADE, 0, 0]);
        let (recs, err) = records(w.bytes());
        assert!(err.is_none(), "{err:?}");
        assert!(
            recs.len() == 3
                && recs[0].tag == TAG_SEC_RATE
                && recs[1].tag == 0x0d
                && recs[2].tag == TAG_ALL_TRADE,
            "records = {recs:?}"
        );
    }

    #[test]
    fn trade_date_decodes() {
        let mut w = Writer::new();
        w.int32(1793664000);
        let rec = Record {
            tag: TAG_DATE,
            body: w.into_bytes(),
        };
        assert_eq!(trade_date(&rec).unwrap(), 1793664000);
    }

    // The tail records that must yield no events: 0x62/0x67/0x6b/0x69 are state
    // updates, and 0x69 must be terminated by 0xff.
    #[test]
    fn state_only_records() {
        let payload = [
            0x62, 0x00, 0x00, //
            0x67, 0x01, 0x02, //
            0x6b, 0x00, // R_FORTS_SESSION: packed L session = 0
            0x69, 0x01, 0x02, 0xff,
        ];
        let (recs, err) = records(&payload);
        let tags: Vec<u8> = recs.iter().map(|r| r.tag).collect();
        assert!(
            err.is_none() && recs.len() == 4,
            "records = {tags:x?}, {err:?}"
        );
        for rec in &recs {
            assert!(
                [0x62, 0x67, 0x6b, 0x69].contains(&rec.tag),
                "unexpected tag {:#04x}",
                rec.tag
            );
        }
        // Without the 0xff terminator the rest of the frame cannot be split.
        let (_, err) = records(&[0x69, 0x01, 0x02]);
        assert!(
            matches!(err, Some(RecordsError::Unknown { tag: 0x69, .. })),
            "unterminated 0x69: err = {err:?}, want Unknown(0x69)"
        );
    }
}
