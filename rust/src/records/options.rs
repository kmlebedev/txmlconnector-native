//! Port of `native/records/options.go`: the unsized option records (D
//! layouts; options.md).

use super::{RecordsError, Result, malformed, read_c_text};
use crate::wire::Reader;

/// R_FAMILY.
pub(crate) const TAG_FAMILY: u8 = 0x6f;
/// R_END_OF_FAMILY.
pub(crate) const TAG_END_OF_FAMILY: u8 = 0x71;
/// Closes the R_FAMILY list of one underlying (D: FUN_180396720, "R_END_OF_FAMILIES"; S: production 5x 0x6f then 70 395c 00).
pub(crate) const TAG_END_OF_FAMILIES: u8 = 0x70;
/// R_STRIKES.
pub(crate) const TAG_STRIKES: u8 = 0x78;

/// One R_FAMILY body: W secid, Z6 opt_code, L, L.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FamilyRecord {
    pub(crate) sec_id: u16,
    pub(crate) opt_code: String,
    pub(crate) first: i64,
    pub(crate) second: i64,
}

/// One R_END_OF_FAMILY body: W secid, Z6 opt_code, L, Z512.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EndOfFamilyRecord {
    pub(crate) sec_id: u16,
    pub(crate) opt_code: String,
    pub(crate) code: i64,
    pub(crate) text: String,
}

/// R_END_OF_FAMILIES: W secid, Z512 text (empty on success; a non-empty text
/// is I).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EndOfFamiliesRecord {
    pub(crate) sec_id: u16,
    pub(crate) text: String,
}

/// One R_STRIKES body: W secid, L family_id, {Z26 opt_code, B cp, L price}*
/// terminated by an empty opt_code, then B final.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StrikesRecord {
    pub(crate) sec_id: u16,
    pub(crate) family_id: i64,
    pub(crate) items: Vec<StrikeItem>,
    pub(crate) r#final: u8,
}

/// One item of [`StrikesRecord`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StrikeItem {
    pub(crate) opt_code: String,
    pub(crate) cp: u8,
    pub(crate) price: i64,
}

fn read_end_of_families(r: &mut Reader<'_>) -> Result<EndOfFamiliesRecord> {
    let sec_id = r
        .uint16()
        .map_err(|e| malformed("R_END_OF_FAMILIES secid", e))?;
    let text = read_c_text(r, 0x200, "R_END_OF_FAMILIES text")?;
    Ok(EndOfFamiliesRecord { sec_id, text })
}

/// Decodes R_END_OF_FAMILIES (0x70).
pub(crate) fn parse_end_of_families(body: &[u8]) -> Result<EndOfFamiliesRecord> {
    let mut r = Reader::new(body);
    let out = read_end_of_families(&mut r)?;
    trailing(&r, "R_END_OF_FAMILIES")?;
    Ok(out)
}

fn read_family(r: &mut Reader<'_>) -> Result<FamilyRecord> {
    let sec_id = r.uint16().map_err(|e| malformed("R_FAMILY secid", e))?;
    let opt_code = read_c_text(r, 6, "R_FAMILY opt_code")?;
    let first = r.int32().map_err(|e| malformed("R_FAMILY first", e))?;
    let second = r.int32().map_err(|e| malformed("R_FAMILY second", e))?;
    Ok(FamilyRecord {
        sec_id,
        opt_code,
        first: i64::from(first),
        second: i64::from(second),
    })
}

fn read_end_of_family(r: &mut Reader<'_>) -> Result<EndOfFamilyRecord> {
    let sec_id = r
        .uint16()
        .map_err(|e| malformed("R_END_OF_FAMILY secid", e))?;
    let opt_code = read_c_text(r, 6, "R_END_OF_FAMILY opt_code")?;
    let value = r
        .int32()
        .map_err(|e| malformed("R_END_OF_FAMILY value", e))?;
    let text = read_c_text(r, 512, "R_END_OF_FAMILY text")?;
    Ok(EndOfFamilyRecord {
        sec_id,
        opt_code,
        code: i64::from(value),
        text,
    })
}

fn read_strikes(r: &mut Reader<'_>) -> Result<StrikesRecord> {
    let sec_id = r.uint16().map_err(|e| malformed("R_STRIKES secid", e))?;
    let family = r.int32().map_err(|e| malformed("R_STRIKES family", e))?;
    let mut out = StrikesRecord {
        sec_id,
        family_id: i64::from(family),
        ..Default::default()
    };
    loop {
        let code = read_c_text(r, 26, "R_STRIKES opt_code")?;
        if code.is_empty() {
            break;
        }
        let cp = r.byte().map_err(|e| malformed("R_STRIKES cp", e))?;
        let price = r.int32().map_err(|e| malformed("R_STRIKES price", e))?;
        out.items.push(StrikeItem {
            opt_code: code,
            cp,
            price: i64::from(price),
        });
    }
    out.r#final = r.byte().map_err(|e| malformed("R_STRIKES final", e))?;
    Ok(out)
}

/// Consumes one 0x6f/0x70/0x71/0x78 body from the splitter reader.
pub(crate) fn skip_option_record(tag: u8, r: &mut Reader<'_>) -> Result<()> {
    match tag {
        TAG_FAMILY => read_family(r).map(|_| ()),
        TAG_END_OF_FAMILY => read_end_of_family(r).map(|_| ()),
        TAG_END_OF_FAMILIES => read_end_of_families(r).map(|_| ()),
        TAG_STRIKES => read_strikes(r).map(|_| ()),
        _ => Err(RecordsError::Malformed(format!(
            "options: unexpected tag {tag:#x}"
        ))),
    }
}

fn trailing(r: &Reader<'_>, what: &str) -> Result<()> {
    if r.len() > 0 {
        return Err(RecordsError::Malformed(format!(
            "{what}: {} trailing bytes",
            r.len()
        )));
    }
    Ok(())
}

/// Decodes one 0x6f body.
pub(crate) fn parse_family(body: &[u8]) -> Result<FamilyRecord> {
    let mut r = Reader::new(body);
    let out = read_family(&mut r)?;
    trailing(&r, "R_FAMILY")?;
    Ok(out)
}

/// Decodes one 0x71 body.
pub(crate) fn parse_end_of_family(body: &[u8]) -> Result<EndOfFamilyRecord> {
    let mut r = Reader::new(body);
    let out = read_end_of_family(&mut r)?;
    trailing(&r, "R_END_OF_FAMILY")?;
    Ok(out)
}

/// Decodes one 0x78 body.
pub(crate) fn parse_strikes(body: &[u8]) -> Result<StrikesRecord> {
    let mut r = Reader::new(body);
    let out = read_strikes(&mut r)?;
    trailing(&r, "R_STRIKES")?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::records;
    use crate::wire::Writer;

    fn family_record(sec_id: u16, code: &str, first: i32, second: i32) -> Vec<u8> {
        let mut w = Writer::new();
        w.uint16(sec_id);
        w.string(code, 6);
        w.int32(first);
        w.int32(second);
        [&[TAG_FAMILY][..], w.bytes()].concat()
    }

    fn strikes_record(sec_id: u16, family_id: i32) -> Vec<u8> {
        let mut w = Writer::new();
        w.uint16(sec_id);
        w.int32(family_id);
        w.string("OPT1", 26);
        w.byte(b'C');
        w.int32(100);
        w.string("", 26); // end of strikes
        w.byte(1);
        [&[TAG_STRIKES][..], w.bytes()].concat()
    }

    fn end_of_family_record(sec_id: u16, code: &str) -> Vec<u8> {
        let mut w = Writer::new();
        w.uint16(sec_id);
        w.string(code, 6);
        w.int32(4);
        w.string("bad option", 512);
        [&[TAG_END_OF_FAMILY][..], w.bytes()].concat()
    }

    // The unsized 0x6f/0x71/0x78 records split and decode.
    #[test]
    fn options_records_split() {
        let stream = [
            family_record(26, "SBER", 0, 1),
            strikes_record(26, 5),
            end_of_family_record(26, "OPT1"),
        ]
        .concat();
        let (recs, err) = records(&stream);
        assert!(
            err.is_none() && recs.len() == 3,
            "records = {recs:?}, {err:?}"
        );
        let family = parse_family(&recs[0].body).unwrap();
        assert!(
            family.sec_id == 26 && family.opt_code == "SBER" && family.second == 1,
            "family = {family:?}"
        );
        let strikes = parse_strikes(&recs[1].body).unwrap();
        assert!(
            strikes.sec_id == 26 && strikes.family_id == 5 && strikes.items.len() == 1,
            "strikes = {strikes:?}"
        );
        assert_eq!(
            strikes.items[0],
            StrikeItem {
                opt_code: "OPT1".into(),
                cp: b'C',
                price: 100
            }
        );
        assert_eq!(strikes.r#final, 1);
        let end = parse_end_of_family(&recs[2].body).unwrap();
        assert!(end.text == "bad option" && end.code == 4, "end = {end:?}");
    }

    // Short/truncated bodies are explicit errors.
    #[test]
    fn options_parse_negatives() {
        assert!(parse_family(&[]).is_err(), "empty family body accepted");
        assert!(
            parse_strikes(&[0x00, 0x1a]).is_err(),
            "short strikes body accepted"
        );
        assert!(
            parse_end_of_family(&[0x00, 0x1a]).is_err(),
            "short end body accepted"
        );
        assert!(parse_end_of_families(&[0x00]).is_err());
    }

    #[test]
    fn end_of_families_decodes_text() {
        let mut w = Writer::new();
        w.uint16(0x395c);
        w.string_bytes(&[0xce, 0xf8, 0xe8, 0xe1, 0xea, 0xe0], 512); // cp1251 "Ошибка"
        let rec = parse_end_of_families(w.bytes()).unwrap();
        assert_eq!((rec.sec_id, rec.text.as_str()), (0x395c, "Ошибка"));
        let mut tail = w.into_bytes();
        tail.push(0);
        assert!(
            parse_end_of_families(&tail).is_err(),
            "trailing byte accepted"
        );
        // The empty success form closes the family list.
        let (recs, err) = records(&[TAG_END_OF_FAMILIES, 0x39, 0x5c, 0x00]);
        assert!(err.is_none() && recs.len() == 1, "{recs:?} {err:?}");
    }
}
