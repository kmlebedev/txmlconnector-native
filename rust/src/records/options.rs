//! Port of the splitter part of `native/records/options.go`: the unsized
//! option records (D layouts; options.md). The typed decoders of these records
//! belong to a later task.

use super::{Result, malformed, read_c_string};
use crate::wire::Reader;

/// R_FAMILY.
pub(crate) const TAG_FAMILY: u8 = 0x6f;
/// R_END_OF_FAMILY.
pub(crate) const TAG_END_OF_FAMILY: u8 = 0x71;
/// Closes the R_FAMILY list of one underlying (D: FUN_180396720, "R_END_OF_FAMILIES"; S: production 5x 0x6f then 70 395c 00).
pub(crate) const TAG_END_OF_FAMILIES: u8 = 0x70;
/// R_STRIKES.
pub(crate) const TAG_STRIKES: u8 = 0x78;

fn cstr(r: &mut Reader<'_>, max: usize, ctx: &str) -> Result<()> {
    read_c_string(r, max)
        .map(|_| ())
        .map_err(|e| super::RecordsError::Malformed(format!("{ctx}: {e}")))
}

// R_FAMILY: W secid, Z6 opt_code, L, L.
fn skip_family(r: &mut Reader<'_>) -> Result<()> {
    r.uint16().map_err(|e| malformed("R_FAMILY secid", e))?;
    cstr(r, 6, "R_FAMILY opt_code")?;
    r.int32().map_err(|e| malformed("R_FAMILY first", e))?;
    r.int32().map_err(|e| malformed("R_FAMILY second", e))?;
    Ok(())
}

fn skip_end_of_family(r: &mut Reader<'_>) -> Result<()> {
    r.uint16()
        .map_err(|e| malformed("R_END_OF_FAMILY secid", e))?;
    cstr(r, 6, "R_END_OF_FAMILY opt_code")?;
    r.int32()
        .map_err(|e| malformed("R_END_OF_FAMILY value", e))?;
    cstr(r, 512, "R_END_OF_FAMILY text")?;
    Ok(())
}

// R_END_OF_FAMILIES: W secid, Z512 text.
fn skip_end_of_families(r: &mut Reader<'_>) -> Result<()> {
    r.uint16()
        .map_err(|e| malformed("R_END_OF_FAMILIES secid", e))?;
    cstr(r, 0x200, "R_END_OF_FAMILIES text")?;
    Ok(())
}

fn skip_strikes(r: &mut Reader<'_>) -> Result<()> {
    r.uint16().map_err(|e| malformed("R_STRIKES secid", e))?;
    r.int32().map_err(|e| malformed("R_STRIKES family", e))?;
    loop {
        let code = read_c_string(r, 26)
            .map_err(|e| super::RecordsError::Malformed(format!("R_STRIKES opt_code: {e}")))?;
        if code.is_empty() {
            break;
        }
        r.byte().map_err(|e| malformed("R_STRIKES cp", e))?;
        r.int32().map_err(|e| malformed("R_STRIKES price", e))?;
    }
    r.byte().map_err(|e| malformed("R_STRIKES final", e))?;
    Ok(())
}

/// Consumes one 0x6f/0x70/0x71/0x78 body from the splitter reader.
pub(crate) fn skip_option_record(tag: u8, r: &mut Reader<'_>) -> Result<()> {
    match tag {
        TAG_FAMILY => skip_family(r),
        TAG_END_OF_FAMILY => skip_end_of_family(r),
        TAG_END_OF_FAMILIES => skip_end_of_families(r),
        TAG_STRIKES => skip_strikes(r),
        _ => Err(super::RecordsError::Malformed(format!(
            "options: unexpected tag {tag:#x}"
        ))),
    }
}
