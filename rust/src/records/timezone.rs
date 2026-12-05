//! Port of `native/records/timezone.go`: the server describes a time zone with a 16-byte block
//! (the RQ_TIME reply and the R_SEC_NEW tail). It looks like Windows `TIME_ZONE_INFORMATION`
//! reduced to 16-bit fields: bias, standard bias, daylight bias, then transition dates. The DLL
//! resolves the block to a Windows zone name (FUN_180433f30); the table holds the blocks seen
//! on the Finam demo server, each checked against the DLL's server_tz and sec_tz.

/// Returns the Windows time zone name the DLL reports for a server time-zone block, or `None`
/// for a block not seen yet.
pub(crate) fn time_zone_name(block: [u8; 16]) -> Option<&'static str> {
    const RUSSIAN: [u8; 16] = [
        0x4c, 0xff, 0x00, 0x00, 0xc4, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    if block == [0u8; 16] {
        Some("UTC")
    } else if block == RUSSIAN {
        // bias -180, daylight -60
        Some("Russian Standard Time")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_blocks() {
        assert_eq!(time_zone_name([0; 16]), Some("UTC"));
        let mut b = [0u8; 16];
        b[..6].copy_from_slice(&[0x4c, 0xff, 0x00, 0x00, 0xc4, 0xff]);
        assert_eq!(time_zone_name(b), Some("Russian Standard Time"));
        b[15] = 1;
        assert_eq!(time_zone_name(b), None);
    }
}
