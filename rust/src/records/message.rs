//! Port of the splitter part of `native/records/message.go`. The typed
//! decoders belong to a later task.

use super::{RecordsError, Result, malformed, read_c_string};
use crate::wire::Reader;

/// R_MSG (0x01), unsized with variable C-strings (messages.md).
pub(crate) const TAG_MESSAGE: u8 = 0x01;
/// R_SRVMSG (0x0f): server text messages in CP1251 (RE-2 capture; the exact tail fields are I).
pub(crate) const TAG_SERVER_MESSAGE: u8 = 0x0f;

/// Consumes one R_MSG body from the splitter reader.
pub(crate) fn skip_message(r: &mut Reader<'_>) -> Result<()> {
    r.byte().map_err(|e| malformed("R_MSG flags", e))?;
    read_c_string(r, 20).map_err(|e| RecordsError::Malformed(format!("R_MSG from: {e}")))?;
    r.int32().map_err(|e| malformed("R_MSG date", e))?;
    read_c_string(r, 1024).map_err(|e| RecordsError::Malformed(format!("R_MSG text: {e}")))?;
    Ok(())
}
