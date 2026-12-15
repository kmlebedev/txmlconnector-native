//! Port of `native/records/candles.go`: R_HISTORY (0x09), the `<candles>` data
//! of gethistorydata.

use super::quotation::quotation_pit;
use super::{Catalog, RecordsError, Result, malformed};
use crate::model::{self, Decimal, Symbol, Timestamp};
use crate::wire;

/// One wire candle: 7 packed ints (time, open, close/high/low deltas to open,
/// unknown field 6, volume), plus an extra value per candle when the record
/// flag is set (openinterest candidate, I). The time is expressed in units of
/// the candle period (see [`Candles::event`]): for 1-minute data that is Unix
/// minutes, for a 5-minute series it is 5-minute units, and so on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Candle {
    /// Absolute for the first candle, a same-unit delta afterwards.
    pub(crate) time: i64,
    pub(crate) open: i64,
    pub(crate) close: i64,
    pub(crate) high: i64,
    pub(crate) low: i64,
    pub(crate) field6: i64,
    pub(crate) volume: i64,
    pub(crate) has_oi: bool,
    pub(crate) oi: i64,
}

/// One R_HISTORY record: W secid, W board, B period, B flag, candles
/// newest-to-oldest, then one L status (0..3).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Candles {
    pub(crate) sec_id: u16,
    pub(crate) board: u16,
    pub(crate) period: u8,
    pub(crate) flag: u8,
    pub(crate) items: Vec<Candle>,
    pub(crate) status: i64,
}

/// Decodes one R_HISTORY body.
pub(crate) fn parse_candles(body: &[u8]) -> Result<Candles> {
    let mut r = wire::Reader::new(body);
    let c = read_history(&mut r, true)?;
    if r.len() != 0 {
        return Err(RecordsError::Malformed(format!(
            "R_HISTORY: {} trailing bytes after status",
            r.len()
        )));
    }
    Ok(c)
}

/// Reads one R_HISTORY body from `r` up to and including its status and leaves `r` right
/// after it; the splitter and [`parse_candles`] share this walk. R_HISTORY is not
/// length-delimited, and the server may put several records into one RQ_MAIN payload (S,
/// staging 2026-12-15). The DLL ends a record the same way (D: `FUN_1803bcf20` ReadHistory):
/// it reads the first packed L of every candle and, when that value is in 0..3, takes it as
/// the status and returns to the tag loop. A candle time never falls there: the first one is
/// an absolute period count and the later ones are negative deltas (newest-to-oldest). Items
/// are kept only when `keep` is set (the splitter needs the length only).
pub(super) fn read_history(r: &mut wire::Reader<'_>, keep: bool) -> Result<Candles> {
    let mut c = Candles {
        sec_id: r.uint16().map_err(|e| malformed("R_HISTORY secid", e))?,
        board: r.uint16().map_err(|e| malformed("R_HISTORY board", e))?,
        period: r.byte().map_err(|e| malformed("R_HISTORY period", e))?,
        flag: r.byte().map_err(|e| malformed("R_HISTORY flag", e))?,
        ..Default::default()
    };
    while r.len() > 0 {
        let mut next = || {
            r.int32()
                .map(i64::from)
                .map_err(|e| malformed("R_HISTORY candle", e))
        };
        let first = next()?;
        if (0..=3).contains(&first) {
            c.status = first;
            return Ok(c);
        }
        let mut item = Candle {
            time: first,
            open: next()?,
            close: next()?,
            high: next()?,
            low: next()?,
            field6: next()?,
            volume: next()?,
            ..Default::default()
        };
        if c.flag != 0 {
            let oi = r
                .int32()
                .map_err(|e| malformed("R_HISTORY openinterest", e))?;
            item.has_oi = true;
            item.oi = i64::from(oi);
        }
        if keep {
            c.items.push(item);
        }
    }
    Err(RecordsError::Malformed("R_HISTORY: missing status".into()))
}

impl Candles {
    /// Builds the typed `<candles>` event: prices are absolute (open,
    /// open+deltas for close/high/low) with the mode decimals, time is the
    /// accumulated count of candle periods (period seconds from
    /// `<candlekinds>`; kind 1 is the 1-minute series, S) converted to a UTC
    /// instant, and the items are reversed to the DLL chronological order.
    /// `bias` is the server time-zone bias in nanoseconds (Go `time.Duration`,
    /// may be negative).
    ///
    /// When the period is not in `<candlekinds>` and is not kind 1, the event
    /// gets the "unknown candle period N" warning and every candle time stays
    /// the zero instant: guessing 60 s dated 5-minute and daily series decades
    /// off (R8), so an undated series is better than a wrong one.
    pub(crate) fn event(&self, cat: Option<&Catalog>, bias: i64) -> model::Candles {
        let mut ev = model::Candles {
            sec_id: self.sec_id,
            period: i64::from(self.period),
            status: self.status,
            zone_bias: bias,
            ..Default::default()
        };
        let mut decimals = 0u8;
        if let Some(cat) = cat
            && let Some(sec) = cat.security(self.sec_id)
        {
            ev.symbol = Symbol::new("", sec.sec_code.clone());
            if let Some(board) = cat.board(self.board) {
                ev.symbol.board = board.code.clone();
            }
            decimals = cat.decimals(self.sec_id, self.board).unwrap_or(0);
            if decimals == 0
                && let Some(pit) = quotation_pit(sec, self.board)
            {
                decimals = pit.decimals;
            }
        }
        // The wire time is in units of the candle period, not always minutes:
        // the 1-minute fixtures match minutes because their period is 60 s. The
        // demo's 5-minute history confirms the rule (raw*300 lands on the trade
        // date) and docs/protocol/history.md records the evidence. The
        // multiplier comes from the session dictionary only: without it the
        // series stays undated.
        let period_seconds = self.period_seconds(cat);
        if period_seconds.is_none() {
            ev.warnings
                .push(format!("unknown candle period {}", self.period));
        }
        let mut units = 0i64;
        for (i, item) in self.items.iter().enumerate() {
            units = if i == 0 {
                item.time
            } else {
                units.wrapping_add(item.time)
            };
            let at = match period_seconds {
                Some(ps) => Timestamp::from_unix_secs_offset(units.saturating_mul(ps), bias),
                None => Timestamp::ZERO,
            };
            let mut candle = model::Candle {
                time: at,
                open: Decimal::new(item.open, decimals),
                close: Decimal::new(item.open.wrapping_add(item.close), decimals),
                high: Decimal::new(item.open.wrapping_add(item.high), decimals),
                low: Decimal::new(item.open.wrapping_add(item.low), decimals),
                volume: item.volume,
                ..Default::default()
            };
            if item.has_oi {
                candle.open_interest = Some(item.oi);
            }
            ev.items.push(candle);
        }
        ev.items.reverse();
        ev
    }

    /// Resolves the wire time unit of the record from `<candlekinds>`. Kind 1
    /// is the 1-minute series (S), so its 60-second unit is known even before
    /// the dictionary arrives; any other kind is unknown until then and the
    /// caller must not guess.
    fn period_seconds(&self, cat: Option<&Catalog>) -> Option<i64> {
        if let Some(cat) = cat {
            for kind in &cat.startup().candle_kinds {
                if kind.id == self.period && kind.period > 0 {
                    return Some(i64::from(kind.period));
                }
            }
        }
        (self.period == 1).then_some(60)
    }
}

/// Merges the multipart history replies (status 2 parts followed by the final
/// status) into the single chronological `<candles>` callback of the DLL:
/// items are concatenated in arrival order and then reversed.
pub(crate) fn combine_candles(
    parts: &[Candles],
    cat: Option<&Catalog>,
    bias: i64,
) -> model::Candles {
    let mut out = model::Candles::default();
    if parts.is_empty() {
        return out;
    }
    for part in parts {
        let ev = part.event(cat, bias);
        out.symbol = ev.symbol;
        out.sec_id = ev.sec_id;
        out.period = ev.period;
        out.status = ev.status;
        out.zone_bias = ev.zone_bias;
        // The parts share one series, so their warnings are the same: keep each
        // warning once and never tag the merged series with duplicates.
        for warning in ev.warnings {
            if !out.warnings.contains(&warning) {
                out.warnings.push(warning);
            }
        }
        // Each event is already chronological (oldest first) and the parts
        // arrive newest part first (status 2 parts before the final one), so
        // concatenate the parts in reverse arrival order and never reverse the
        // candles themselves.
        let mut items = ev.items;
        items.append(&mut out.items);
        out.items = items;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{self, Timestamp};
    use crate::records::catalog::{Catalog, load_catalog};
    use crate::records::{TAG_CANDLES, TAG_OVERNIGHT, records};
    use crate::testutil::{dec_norm, dmy_hms, fixture, fixture_text, norm_num, xml_attr};
    use crate::wire::Writer;
    use std::sync::Arc;

    const MIN_NS: i64 = 60 * 1_000_000_000;

    fn parts(names: &[&str]) -> Vec<Candles> {
        names
            .iter()
            .map(|name| {
                let (recs, err) = records(&fixture(&format!("records/testdata/{name}")));
                assert!(err.is_none(), "{name}: {err:?}");
                parse_candles(&recs[0].body).unwrap_or_else(|e| panic!("{name}: {e}"))
            })
            .collect()
    }

    // Typed comparison of an event with a DLL `<candles>` callback: the header
    // attributes and every candle (the wall clock is time - zone_bias).
    fn assert_matches_dll(ev: &model::Candles, xml: &str) {
        let xml = match xml.find("</candles>") {
            Some(i) => &xml[..i + "</candles>".len()],
            None => xml,
        };
        assert_eq!(ev.sec_id.to_string(), xml_attr(xml, "secid").unwrap());
        assert_eq!(ev.symbol.board, xml_attr(xml, "board").unwrap());
        assert_eq!(ev.symbol.sec_code, xml_attr(xml, "seccode").unwrap());
        assert_eq!(ev.period.to_string(), xml_attr(xml, "period").unwrap());
        assert_eq!(ev.status.to_string(), xml_attr(xml, "status").unwrap());
        let items: Vec<&str> = xml.split("<candle ").skip(1).collect();
        assert_eq!(ev.items.len(), items.len());
        for (i, (c, x)) in ev.items.iter().zip(&items).enumerate() {
            let wall = Timestamp::from_unix_nanos(c.time.unix_nanos() - ev.zone_bias);
            assert_eq!(dmy_hms(wall), xml_attr(x, "date").unwrap(), "candle {i}");
            assert_eq!(
                dec_norm(c.open),
                norm_num(xml_attr(x, "open").unwrap()),
                "candle {i}"
            );
            assert_eq!(
                dec_norm(c.close),
                norm_num(xml_attr(x, "close").unwrap()),
                "candle {i}"
            );
            assert_eq!(
                dec_norm(c.high),
                norm_num(xml_attr(x, "high").unwrap()),
                "candle {i}"
            );
            assert_eq!(
                dec_norm(c.low),
                norm_num(xml_attr(x, "low").unwrap()),
                "candle {i}"
            );
            assert_eq!(
                c.volume.to_string(),
                xml_attr(x, "volume").unwrap(),
                "candle {i}"
            );
            assert!(c.open_interest.is_none(), "candle {i}");
        }
    }

    // The live 0x09 record (10 SBER one-minute candles) against the DLL callback.
    #[test]
    fn candles_match_dll() {
        let payload = fixture("records/testdata/candles-live.hex.gz");
        let (recs, err) = records(&payload);
        assert!(err.is_none(), "Records: {err:?}");
        assert!(
            recs.len() == 1 && recs[0].tag == TAG_CANDLES,
            "records = {recs:?}"
        );
        let part = parse_candles(&recs[0].body).unwrap();
        assert!(
            part.items.len() == 10 && part.status == 1,
            "items/status = {}/{}",
            part.items.len(),
            part.status
        );
        let catalog = load_catalog("main1-demo.hex.gz");
        let ev = part.event(Some(&catalog), 0);
        assert_matches_dll(&ev, &fixture_text("records/testdata/candles-dll.xml.gz"));
        // Values copied from the DLL callback: first (oldest) candle.
        assert_eq!(
            ev.items[0].time,
            Timestamp::from_civil(2026, 11, 4, 18, 35, 0, 0)
        );
        assert_eq!(ev.items[0].open.to_string(), "291.42");
        assert_eq!(ev.items[0].volume, 1173);
    }

    // Two parts (status 2 then 1) are the single chronological DLL callback of
    // the oracle multipart fixture.
    #[test]
    fn candles_multipart() {
        let catalog = load_catalog("main1-demo.hex.gz");
        let parts = parts(&["candles-part1-inject.hex", "candles-part2-inject.hex"]);
        assert!(
            parts[0].status == 2 && parts[1].status == 1,
            "statuses = {}/{}",
            parts[0].status,
            parts[1].status
        );
        let ev = combine_candles(&parts, Some(&catalog), 0);
        assert_matches_dll(
            &ev,
            fixture_text("records/testdata/candles-multipart-dll.xml").trim(),
        );
    }

    // Builds one synthetic R_HISTORY record for the given wire items (newest
    // first, minutes/deltas as the wire format).
    fn candle_record(sec_id: u16, board: u16, period: u8, flag: u8, items: &[Candle]) -> Vec<u8> {
        let mut w = Writer::new();
        w.uint16(sec_id);
        w.uint16(board);
        w.byte(period);
        w.byte(flag);
        for item in items {
            w.int32(item.time as i32);
            w.int32(item.open as i32);
            w.int32(item.close as i32);
            w.int32(item.high as i32);
            w.int32(item.low as i32);
            w.int32(item.field6 as i32);
            w.int32(item.volume as i32);
        }
        w.int32(1); // final status
        let mut out = vec![TAG_CANDLES];
        out.extend_from_slice(w.bytes());
        out
    }

    fn parse_one(payload: &[u8]) -> Candles {
        let (recs, err) = records(payload);
        assert!(err.is_none(), "Records: {err:?}");
        parse_candles(&recs[0].body).unwrap()
    }

    fn hhmm(t: Timestamp) -> String {
        let (_, _, _, h, m, _, _) = t.civil();
        format!("{h:02}:{m:02}")
    }

    // The P1 regression: combine on one 10-candle part keeps the DLL
    // chronological order (18:35 -> 18:44) and matches the live callback.
    #[test]
    fn combine_candles_single_part_order() {
        let (recs, _) = records(&fixture("records/testdata/candles-live.hex.gz"));
        let part = parse_candles(&recs[0].body).unwrap();
        let catalog = load_catalog("main1-demo.hex.gz");
        let combined = combine_candles(&[part], Some(&catalog), 0);
        assert_eq!(combined.items.len(), 10);
        assert_eq!(
            hhmm(combined.items[0].time),
            "18:35",
            "double reverse regression"
        );
        assert_eq!(hhmm(combined.items[9].time), "18:44");
        assert_matches_dll(
            &combined,
            &fixture_text("records/testdata/candles-dll.xml.gz"),
        );
    }

    // The P1 multipart regression with more than one candle per part: parts
    // arrive newest first and each part is already chronological; the result
    // must be 18:41..18:44.
    #[test]
    fn combine_candles_multipart_order() {
        let part1 = candle_record(
            26,
            37,
            1,
            0,
            &[
                Candle {
                    time: 29896964,
                    open: 2914600,
                    ..Default::default()
                }, // 18:44 absolute
                Candle {
                    time: -1,
                    open: 2914200,
                    ..Default::default()
                }, // 18:43 delta
            ],
        );
        let part2 = candle_record(
            26,
            37,
            1,
            0,
            &[
                Candle {
                    time: 29896962,
                    open: 2914100,
                    ..Default::default()
                }, // 18:42 absolute
                Candle {
                    time: -1,
                    open: 2914000,
                    ..Default::default()
                }, // 18:41 delta
            ],
        );
        let parts = vec![parse_one(&part1), parse_one(&part2)];
        let catalog = load_catalog("main1-demo.hex.gz");
        let combined = combine_candles(&parts, Some(&catalog), 0);
        assert_eq!(combined.items.len(), 4);
        let want = ["18:41", "18:42", "18:43", "18:44"];
        for (i, item) in combined.items.iter().enumerate() {
            assert_eq!(
                hhmm(item.time),
                want[i],
                "item {i} (parts must be reversed, items kept)"
            );
        }
    }

    // The P2.1 regression: the wire minutes are the server wall clock, the
    // event time is UTC (15:44Z) and the wall clock (time - zone_bias) keeps 18:44.
    #[test]
    fn candles_time_bias() {
        let (recs, _) = records(&fixture("records/testdata/candles-live.hex.gz"));
        let part = parse_candles(&recs[0].body).unwrap();
        let catalog = load_catalog("main1-demo.hex.gz");
        let bias = -180 * MIN_NS;
        let ev = part.event(Some(&catalog), bias);
        let last = ev.items.last().unwrap();
        assert_eq!(hhmm(last.time), "15:44", "event time must be 15:44Z");
        assert_eq!(ev.zone_bias, bias);
        let wall = Timestamp::from_unix_nanos(last.time.unix_nanos() - ev.zone_bias);
        assert_eq!(
            dmy_hms(wall),
            "04.11.2026 18:44:00",
            "the wall clock must stay 18:44"
        );
    }

    // `candle_record` with the final status replaced.
    fn history_record_with_status(status: u8, items: &[Candle]) -> Vec<u8> {
        let mut rec = candle_record(26, 37, 1, 0, items);
        assert_eq!(*rec.last().unwrap(), 0x10, "candle_record status head");
        *rec.last_mut().unwrap() = status << 4;
        rec
    }

    // The live server response where several unsized R_HISTORY records share one
    // RQ_MAIN payload (staging 2026-12-15): the 10-candle live record (negative
    // time deltas), both injected parts, records with status 0 and 3, and a
    // non-history record after them. Each record must split and decode exactly as
    // it does alone.
    #[test]
    fn history_splitter_parses_concatenated_records() {
        let candle = |time, open, volume| Candle {
            time,
            open,
            volume,
            ..Default::default()
        };
        let alone = [
            fixture("records/testdata/candles-live.hex.gz"),
            fixture("records/testdata/candles-part1-inject.hex"),
            fixture("records/testdata/candles-part2-inject.hex"),
            history_record_with_status(0, &[candle(29896964, 29146, 1), candle(-1, 29140, 2)]),
            history_record_with_status(3, &[]),
        ];
        let mut concat = Vec::new();
        let mut want = Vec::new();
        for (i, rec) in alone.iter().enumerate() {
            let (recs, err) = records(rec);
            assert!(
                err.is_none() && recs.len() == 1,
                "record {i} alone: {err:?}"
            );
            want.push(parse_candles(&recs[0].body).unwrap());
            concat.extend_from_slice(rec);
        }
        concat.extend_from_slice(&[TAG_OVERNIGHT, 1]);
        let (recs, err) = records(&concat);
        assert!(err.is_none(), "Records(concatenated history): {err:?}");
        assert_eq!(recs.len(), alone.len() + 1, "records = {recs:?}");
        assert_eq!(recs[alone.len()].tag, TAG_OVERNIGHT);
        for (i, w) in want.iter().enumerate() {
            assert_eq!(recs[i].tag, TAG_CANDLES, "record {i}");
            assert_eq!(&parse_candles(&recs[i].body).unwrap(), w, "record {i}");
        }
        let statuses: Vec<i64> = want.iter().map(|c| c.status).collect();
        assert_eq!(statuses, [1, 2, 1, 0, 3]);
        let items: Vec<usize> = want.iter().map(|c| c.items.len()).collect();
        assert_eq!(items, [10, 1, 1, 2, 0]);
    }

    // The DLL end-of-record rule (D: FUN_1803bcf20): the status is the first
    // candle value in 0..3, whatever its packed width, so a two-byte encoding of
    // 1 still ends the record before the next tag.
    #[test]
    fn history_status_by_value() {
        let rec = fixture("records/testdata/candles-part2-inject.hex");
        assert_eq!(*rec.last().unwrap(), 0x10, "part2 status head");
        let mut wide = rec[..rec.len() - 1].to_vec();
        wide.extend_from_slice(&[0x11, 0x00, TAG_OVERNIGHT, 1]);
        let (recs, err) = records(&wide);
        assert!(err.is_none(), "Records: {err:?}");
        assert!(
            recs.len() == 2 && recs[0].tag == TAG_CANDLES && recs[1].tag == TAG_OVERNIGHT,
            "records = {recs:?}"
        );
        let part = parse_candles(&recs[0].body).unwrap();
        assert_eq!((part.status, part.items.len()), (1, 1));
    }

    // The diagnostics of the unsized walk: a record cut before its status and
    // bytes after the status of a single body.
    #[test]
    fn history_record_errors() {
        let rec = fixture("records/testdata/candles-part1-inject.hex");
        let err = records(&rec[..rec.len() - 1])
            .1
            .expect("no status accepted");
        assert!(
            err.to_string().contains("R_HISTORY: missing status"),
            "err = {err}"
        );
        let err = records(&rec[..rec.len() - 3])
            .1
            .expect("cut candle accepted");
        assert!(err.to_string().contains("R_HISTORY candle"), "err = {err}");
        let mut body = rec[1..].to_vec();
        body.push(0x10);
        let err = parse_candles(&body).expect_err("trailing bytes accepted");
        assert!(
            err.to_string().contains("1 trailing bytes after status"),
            "err = {err}"
        );
    }

    fn ymd_hm(t: Timestamp) -> String {
        let (y, mo, d, h, mi, _, _) = t.civil();
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
    }

    // The P1 fix of the live demo run of 05.11.2026: the wire time of a candle
    // record is expressed in units of the candle period, not always in Unix
    // minutes. With period kind 2 (300 s) the absolute value 5979680 is
    // 05.11.2026 18:40 MSK, not a 1981 date.
    #[test]
    fn candles_time_unit_follows_period() {
        let payload = candle_record(
            26,
            37,
            2,
            0,
            &[
                Candle {
                    time: 5979680,
                    open: 2932200,
                    ..Default::default()
                }, // newest: 18:40 MSK
                Candle {
                    time: -1,
                    open: 2931300,
                    ..Default::default()
                }, // 18:35 MSK
            ],
        );
        let part = parse_one(&payload);
        let catalog = load_catalog("main1-demo.hex.gz");
        let bias = -180 * MIN_NS;
        let ev = part.event(Some(&catalog), bias);
        assert_eq!(ev.items.len(), 2);
        assert_eq!(
            ymd_hm(ev.items[0].time),
            "2026-11-05 15:35",
            "first candle (18:35 MSK)"
        );
        assert_eq!(
            ymd_hm(ev.items[1].time),
            "2026-11-05 15:40",
            "last candle (18:40 MSK)"
        );
        let wall = Timestamp::from_unix_nanos(ev.items[1].time.unix_nanos() - ev.zone_bias);
        assert_eq!(dmy_hms(wall), "05.11.2026 18:40:00");
    }

    // The session catalog before RQ_STARTUP: it knows no <candlekinds>, so a
    // period must not be guessed.
    fn empty_startup_catalog() -> Catalog {
        Catalog::new(Arc::new(model::Startup::default()))
    }

    // The R8 regression: the wire time unit comes from <candlekinds>, so a
    // period absent from the dictionary cannot be dated. The event carries the
    // "unknown candle period N" warning and keeps zero times instead of
    // silently falling back to 60-second minutes.
    #[test]
    fn candles_unknown_period_does_not_guess_minutes() {
        let payload = candle_record(
            26,
            37,
            2,
            0,
            &[
                Candle {
                    time: 500000,
                    open: 2914600,
                    ..Default::default()
                }, // 60 s fallback would be 04.12.1970
                Candle {
                    time: -1,
                    open: 2914200,
                    ..Default::default()
                },
            ],
        );
        let part = parse_one(&payload);
        let ev = part.event(Some(&empty_startup_catalog()), 0);
        assert_eq!(ev.warnings, vec!["unknown candle period 2".to_owned()]);
        assert_eq!(ev.items.len(), 2);
        for (i, item) in ev.items.iter().enumerate() {
            assert_eq!(item.time, Timestamp::ZERO, "item {i}: no guessed minutes");
            assert_ne!(
                item.time.civil().0,
                1970,
                "item {i}: 60-second fallback came back"
            );
        }
    }

    // The S-observed exception: kind 1 is the 1-minute series, so period 1 is
    // 60 s even before <candlekinds> arrives.
    #[test]
    fn candles_period_one_falls_back_to_minute() {
        let payload = candle_record(
            26,
            37,
            1,
            0,
            &[
                Candle {
                    time: 29896964,
                    open: 2914600,
                    ..Default::default()
                },
                Candle {
                    time: -1,
                    open: 2914200,
                    ..Default::default()
                },
            ],
        );
        let part = parse_one(&payload);
        let ev = part.event(Some(&empty_startup_catalog()), 0);
        assert!(ev.warnings.is_empty(), "warnings = {:?}", ev.warnings);
        assert_eq!(
            ev.items[1].time,
            Timestamp::from_unix_nanos(29896964 * MIN_NS)
        );
    }

    // The multipart path: the warning of an undatable series is not lost or
    // duplicated when parts merge.
    #[test]
    fn combine_candles_carries_unknown_period_warning() {
        let parts: Vec<Candles> = [
            candle_record(
                26,
                37,
                2,
                0,
                &[Candle {
                    time: 500000,
                    open: 2914600,
                    ..Default::default()
                }],
            ),
            candle_record(
                26,
                37,
                2,
                0,
                &[Candle {
                    time: 499999,
                    open: 2914200,
                    ..Default::default()
                }],
            ),
        ]
        .iter()
        .map(|p| parse_one(p))
        .collect();
        let combined = combine_candles(&parts, Some(&empty_startup_catalog()), 0);
        assert_eq!(
            combined.warnings,
            vec!["unknown candle period 2".to_owned()]
        );
        assert_eq!(combined.items.len(), 2);
        for (i, item) in combined.items.iter().enumerate() {
            assert_eq!(item.time, Timestamp::ZERO, "item {i}");
        }
    }

    #[test]
    fn parse_candles_rejects_malformed() {
        let full = candle_record(
            26,
            37,
            1,
            0,
            &[Candle {
                time: 5,
                open: 7,
                ..Default::default()
            }],
        );
        let body = &full[1..];
        for n in 0..body.len() {
            assert!(parse_candles(&body[..n]).is_err(), "prefix {n}");
        }
        // Status out of 0..3.
        let mut bad = body[..body.len() - 1].to_vec();
        bad.push(9);
        assert!(parse_candles(&bad).is_err());
        // The open interest flag adds an eighth value per candle.
        let mut w = Writer::new();
        w.uint16(26);
        w.uint16(37);
        w.byte(1);
        w.byte(1);
        for v in [5, 7, 1, 2, 3, 4, 5, 99] {
            w.int32(v);
        }
        w.int32(1);
        let c = parse_candles(w.bytes()).unwrap();
        assert!(c.items[0].has_oi && c.items[0].oi == 99);
        let ev = c.event(None, 0);
        assert_eq!(ev.items[0].open_interest, Some(99));
    }
}
