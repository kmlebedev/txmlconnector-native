//! Port of `native/records/misc.go`: the remaining RQ_MAIN records of task 12.
//! None of them produces XML callbacks (docs/protocol/records.md, RE-1): they
//! only update dictionaries/counters, so the splitter reads them (to stay
//! aligned) and yields no events. Their tag constants (R_BOARD, R_FORTS_SESSION,
//! R_EDP_RATE, AmBOOK, R_SYSPARAMS, the empty state record and ReadICA) live in
//! `records/mod.rs` next to the splitter.

use super::{RecordsError, Result, malformed};
use crate::wire::Reader;

/// The R_EDP_RATE body: Z4 currency pair part, Z25 name, B, L rate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EdpRate {
    pub(crate) pair: String,
    pub(crate) name: String,
    pub(crate) byte: u8,
    pub(crate) rate: i32,
}

/// Decodes R_EDP_RATE (0x6e, docs/protocol/records.md); the strings are cp1251
/// on the wire (R8/R11).
pub(crate) fn parse_edp_rate(body: &[u8]) -> Result<EdpRate> {
    let mut rd = Reader::new(body);
    let pair = rd
        .string_bytes(4)
        .map_err(|e| malformed("R_EDP_RATE pair", e))?;
    let name = rd
        .string_bytes(25)
        .map_err(|e| malformed("R_EDP_RATE name", e))?;
    Ok(EdpRate {
        pair: super::startup::cp1251(pair),
        name: super::startup::cp1251(name),
        byte: rd.byte().map_err(|e| malformed("R_EDP_RATE byte", e))?,
        rate: rd.int32().map_err(|e| malformed("R_EDP_RATE rate", e))?,
    })
}

/// One level of the AmBOOK loop. The flags byte selects which optional fields
/// follow (bits 1,2,4,8,16 -> B, L, L, Z4, L; I).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AmBookLevel {
    pub(crate) flags: u8,
    pub(crate) byte: u8,
    pub(crate) int1: i32,
    pub(crate) int2: i32,
    pub(crate) text: String,
    pub(crate) int3: i32,
}

/// The AmBOOK body: W secid then the level loop; 0xff ends the record (RE-1
/// FUN_1803bea70; live r10 body 20 86 ff = an empty book).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AmBook {
    pub(crate) sec_id: u16,
    pub(crate) levels: Vec<AmBookLevel>,
}

/// Decodes AmBOOK (0x5c).
pub(crate) fn parse_am_book(body: &[u8]) -> Result<AmBook> {
    let mut r = Reader::new(body);
    let mut a = AmBook {
        sec_id: r.uint16().map_err(|e| malformed("AmBOOK secid", e))?,
        levels: Vec::new(),
    };
    loop {
        let flags = r.byte().map_err(|e| malformed("AmBOOK flags", e))?;
        if flags == 0xff {
            return Ok(a);
        }
        if flags & !0x1f != 0 {
            return Err(RecordsError::Malformed(format!(
                "AmBOOK: unsupported flags {flags:#04x}"
            )));
        }
        let mut level = AmBookLevel {
            flags,
            ..Default::default()
        };
        if flags & 0x01 != 0 {
            level.byte = r.byte().map_err(|e| malformed("AmBOOK byte", e))?;
        }
        if flags & 0x02 != 0 {
            level.int1 = r.int32().map_err(|e| malformed("AmBOOK int1", e))?;
        }
        if flags & 0x04 != 0 {
            level.int2 = r.int32().map_err(|e| malformed("AmBOOK int2", e))?;
        }
        if flags & 0x08 != 0 {
            let t = r.string_bytes(4).map_err(|e| malformed("AmBOOK text", e))?;
            level.text = super::startup::cp1251(t);
        }
        if flags & 0x10 != 0 {
            level.int3 = r.int32().map_err(|e| malformed("AmBOOK int3", e))?;
        }
        a.levels.push(level);
    }
}

/// Decodes R_FORTS_SESSION (0x6b): L session. The optional trailing B (read by
/// the DLL only "if bytes remain", records.md:37) is not read: the live E07
/// records carry only the packed session, and reading it unconditionally would
/// swallow the next record's tag (I). A future RE pass can pin the condition.
pub(crate) fn parse_forts_session(body: &[u8]) -> Result<i32> {
    Reader::new(body)
        .int32()
        .map_err(|e| malformed("R_FORTS_SESSION session", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::message::TAG_SERVER_MESSAGE;
    use crate::records::order::parse_order_new;
    use crate::records::server_message::parse_server_message;
    use crate::records::{
        RecordsError, TAG_AM_BOOK, TAG_BOARD, TAG_EDP_RATE, TAG_FORTS_SESSION, TAG_ORDER_NEW,
        TAG_READ_ICA, TAG_STATE, TAG_SYS_PARAMS, records,
    };
    use crate::testutil::fixture;
    use crate::wire::Writer;
    use std::collections::HashMap;

    // The records of the live dumps are split and their parsers accept the real
    // bodies: none of them produces events (compact live-session slice of the
    // task 12 records: 8x R_FORTS_SESSION, one AmBOOK, three R_WRAPPER records
    // with nested R_EDP_RATE).
    #[test]
    fn misc_live_records() {
        let (recs, err) = records(&fixture("records/testdata/misc-live.hex.gz"));
        assert!(err.is_none(), "Records: {err:?}");
        let mut counts: HashMap<u8, usize> = HashMap::new();
        let (mut edp, mut book, mut session) = (None, None, None);
        for rec in &recs {
            *counts.entry(rec.tag).or_default() += 1;
            match rec.tag {
                TAG_EDP_RATE => edp = Some(rec),
                TAG_AM_BOOK => book = Some(rec),
                TAG_FORTS_SESSION => session = Some(rec),
                _ => {}
            }
        }
        let n = |t: u8| counts.get(&t).copied().unwrap_or(0);
        assert!(
            n(TAG_FORTS_SESSION) == 8
                && n(TAG_EDP_RATE) == 3
                && n(TAG_AM_BOOK) == 1
                && n(TAG_SYS_PARAMS) == 1
                && n(TAG_STATE) == 1,
            "tag counts = {counts:?}, want 8x0x6b, 3x0x6e, 1x0x5c, 1x0x5b, 1x0x05"
        );
        parse_forts_session(&session.unwrap().body).expect("R_FORTS_SESSION");
        let rate = parse_edp_rate(&edp.unwrap().body).expect("R_EDP_RATE");
        assert!(
            !rate.name.is_empty() && !rate.pair.is_empty(),
            "R_EDP_RATE = {rate:?}"
        );
        // The live r10 AmBOOK record is an empty book (body 20 86 ff).
        let book_rec = parse_am_book(&book.unwrap().body).unwrap();
        assert!(
            book_rec.sec_id == 0x2086 && book_rec.levels.is_empty(),
            "live AmBOOK = {book_rec:?}"
        );
        // A synthetic level exercises the flags-driven conditional fields.
        let mut w = Writer::new();
        w.uint16(26);
        w.byte(0x0f); // byte+int1+int2+text
        w.byte(7);
        w.int32(100);
        w.int32(200);
        w.string("RUR", 4);
        w.byte(0xff);
        let book_rec = parse_am_book(w.bytes()).unwrap();
        assert!(
            book_rec.sec_id == 26 && book_rec.levels.len() == 1,
            "AmBOOK synthetic = {book_rec:?}"
        );
        let level = &book_rec.levels[0];
        assert!(
            level.byte == 7 && level.int1 == 100 && level.int2 == 200 && level.text == "RUR",
            "AmBOOK level = {level:?}"
        );
    }

    // The full-session goal test: Go reads one hex RQ_MAIN payload per line from
    // the env-gated live dump TXML_DEMO_MAIN. The recorded fixtures are the
    // checked-in equivalent: the demo main1 chunk, the misc slice and the E07
    // tail (0x5b R_SYSPARAMS, the empty 0x05 state record) must all split with
    // no unknown record.
    #[test]
    fn full_live_session_has_no_unknown_records() {
        for name in [
            "main1-demo.hex.gz",
            "misc-live.hex.gz",
            "e07-tail-live.hex.gz",
        ] {
            let payload = fixture(&format!("records/testdata/{name}"));
            assert!(!payload.is_empty(), "{name}: empty payload");
            let (recs, err) = records(&payload);
            assert!(err.is_none(), "{name}: {err:?}");
            assert!(!recs.is_empty(), "{name}: no records");
        }
    }

    // ReadICA 0x7c has a one-byte size (D: FUN_1803983e0 FUN_1801bdf00(r,0,1); S:
    // production load 2026-11-05, nested in R_WRAPPER as 7c 14 <20 bytes> and 7c
    // 08 <8 bytes>) and R_BOARD 0x34 is unsized (D: FUN_180395b40 with
    // param_3=0: W id, B, Z7, Z30, W, B, Z8, B, B).
    #[test]
    fn sized_misc_records() {
        let ica = hex::decode(
            "5f00167c1400295323573f2c3d2b2d243b45485f4a405a54005f000a7c0801285323572d4000",
        )
        .unwrap();
        let mut board = vec![TAG_BOARD, 0, 7, 1];
        board.extend(b"TQBR\x00");
        board.extend(b"Board name\x00");
        board.extend([0, 1, 2]);
        board.extend(b"CODE\x00");
        board.extend([3, 4]);
        let mut payload = ica;
        payload.extend(&board);
        payload.extend([0x3d, 0x10]);
        let (recs, err) = records(&payload);
        assert!(err.is_none(), "Records: {err:?}");
        let tags: Vec<u8> = recs.iter().map(|r| r.tag).collect();
        assert_eq!(tags, [TAG_READ_ICA, TAG_READ_ICA, TAG_BOARD, 0x3d], "tags");
        assert!(
            recs[0].body.len() == 20
                && recs[1].body.len() == 8
                && recs[2].body.len() == board.len() - 1,
            "bodies = {}/{}/{}",
            recs[0].body.len(),
            recs[1].body.len(),
            recs[2].body.len()
        );
    }

    // The compact full-session oracle: the E07 RQ_MAIN tail (41070 bytes, r13)
    // containing the 0x5b R_SYSPARAMS blob, the empty 0x05 state record,
    // R_WRAPPER records and the AmBOOK must split without an unknown record. A
    // poll turns a records error into the unknown-records counter, so the zero
    // here is the same contract.
    #[test]
    fn e07_tail_has_no_unknown_records() {
        let (recs, err) = records(&fixture("records/testdata/e07-tail-live.hex.gz"));
        assert!(err.is_none(), "Records: {err:?}");
        assert!(
            recs.len() >= 600,
            "records = {}, want the full tail (600+)",
            recs.len()
        );
        let mut has_sys_params = false;
        for rec in &recs {
            if rec.tag == TAG_SYS_PARAMS {
                has_sys_params = true;
                assert!(
                    !rec.body.is_empty() && rec.body[0] != 0,
                    "R_SYSPARAMS body = {:x?}",
                    rec.body
                );
            }
        }
        assert!(has_sys_params, "no R_SYSPARAMS record in the E07 tail");
    }

    // The short bodies of the misc parsers.
    #[test]
    fn misc_parsers_negative() {
        assert!(
            parse_am_book(&[]).is_err(),
            "parse_am_book(empty) did not fail"
        );
        assert!(
            parse_am_book(&[0x20]).is_err(),
            "parse_am_book(short secid) did not fail"
        );
        assert!(
            parse_am_book(&[0x20, 0x86, 0x01]).is_err(),
            "parse_am_book(no 0xff) did not fail"
        );
        assert!(
            parse_am_book(&[0x20, 0x86, 0x20, 0xff]).is_err(),
            "unsupported flags accepted"
        );
        assert!(
            parse_forts_session(&[]).is_err(),
            "parse_forts_session(empty) did not fail"
        );
        assert!(
            parse_edp_rate(&[0x45]).is_err(),
            "parse_edp_rate(short) did not fail"
        );
    }

    // The tags whose layouts are not recovered (0x38/0x39/0x42/0x43/0x4f/0x5d/
    // 0x74/0x79) surface a clear unknown-record error instead of being dropped
    // or panicking. The option tags 0x6f/0x71/0x78 are implemented.
    #[test]
    fn known_unseen_tag_returns_unknown_record() {
        for tag in [0x38u8, 0x39, 0x42, 0x43, 0x4f, 0x5d, 0x74, 0x79] {
            let (_, err) = records(&[tag, 0x00, 0x00]);
            assert!(
                matches!(err, Some(RecordsError::Unknown { tag: t, .. }) if t == tag),
                "tag {tag:#04x}: err = {err:?}, want Unknown for the tag"
            );
        }
    }

    // R_RES record fields (type/status/text/txid) and the full inject payload
    // splits 0x0f + 0x3b x2 + 0x03 without an unknown record.
    #[test]
    fn server_message_0x0f() {
        let read = |name: &str| fixture(&format!("records/testdata/{name}"));
        let (recs, err) = records(&read("server-msg-0f-record.hex"));
        assert!(
            err.is_none() && recs.len() == 1 && recs[0].tag == TAG_SERVER_MESSAGE,
            "record split = {recs:?}, {err:?}"
        );
        let msg = parse_server_message(&recs[0].body).unwrap();
        assert!(
            msg.r#type == 1
                && msg.status == 1
                && msg.transaction_id == 90
                && msg.text.contains("(160)"),
            "message = {msg:?}"
        );
        let (rejected, err) = records(&read("server-msg-0f-rejected.hex"));
        assert!(
            err.is_none() && rejected.len() == 1,
            "rejected split = {rejected:?}, {err:?}"
        );
        let rmsg = parse_server_message(&rejected[0].body).unwrap();
        assert!(
            rmsg.status == 2 && rmsg.text.contains("(579)"),
            "rejected = {rmsg:?}"
        );
        let (all, err) = records(&read("server-msg-0f-inject.hex"));
        assert!(err.is_none(), "inject split: {err:?}");
        let tags: Vec<u8> = all.iter().map(|r| r.tag).collect();
        assert_eq!(
            tags,
            [TAG_SERVER_MESSAGE, 0x3b, 0x3b, TAG_ORDER_NEW, 0x0a],
            "inject tags"
        );
    }

    // The whole masked demo RQ_MAIN slice through the splitter and the order
    // parser (the live-soak failure regression). It does nothing when the
    // gitignored capture is absent (Go: t.Skip).
    #[test]
    fn soak_masked_slice_loads() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../.re-run/soak/");
        let mut seen = 0;
        for name in ["demo-main-masked.hex", "demo-main2-masked.hex"] {
            let path = format!("{root}{name}");
            let Ok(data) = std::fs::read_to_string(&path) else {
                continue;
            };
            seen += 1;
            for (n, line) in data.split('\n').enumerate() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let Ok(payload) = hex::decode(line) else {
                    continue;
                };
                let (recs, err) = records(&payload);
                assert!(err.is_none(), "{path} line {} split: {err:?}", n + 1);
                for rec in recs.iter().filter(|r| r.tag == TAG_ORDER_NEW) {
                    parse_order_new(&rec.body)
                        .unwrap_or_else(|e| panic!("{path} line {} order: {e}", n + 1));
                }
            }
        }
        if seen == 0 {
            eprintln!("skipped: no masked soak capture");
        }
    }

    // R_FORTS_SESSION inside R_WRAPPER carries the optional trailing B (S:
    // production load, 5f 0005 6b 42e001 04).
    #[test]
    fn forts_session_optional_byte() {
        let payload = hex::decode("5f00056b42e001045f00056b42e00105").unwrap();
        let (recs, err) = records(&payload);
        assert!(err.is_none(), "Records: {err:?}");
        assert!(
            recs.len() == 2 && recs[0].tag == TAG_FORTS_SESSION && recs[0].body.len() == 4,
            "records = {recs:?}"
        );
    }

    #[test]
    fn edp_rate_decodes_cp1251() {
        let mut w = Writer::new();
        w.string("USD", 4);
        w.string_bytes(&[0xc4, 0xee, 0xeb, 0xeb, 0xe0, 0xf0], 25); // "Доллар"
        w.byte(3);
        w.int32(9050);
        let r = parse_edp_rate(w.bytes()).unwrap();
        assert_eq!(
            (r.pair.as_str(), r.name.as_str(), r.byte, r.rate),
            ("USD", "Доллар", 3, 9050)
        );
    }
}
