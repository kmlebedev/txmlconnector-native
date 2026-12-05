//! Port of `native/records/rps.go`.
/// The RPS/REPO RQ_MAIN records and XML forms are not recovered (rps.md I):
/// only the D literals are known. This explicit error keeps callers honest
/// instead of fabricating a layout. The model events and the NegDeal/Report
/// XML are not wired into the renderer because no record decoder exists yet (I).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("RPS/REPO record layout is not recovered (I)")]
#[cfg(test)]
pub(crate) struct RpsLayoutError;

#[cfg(test)]
mod tests {
    use super::*;

    // The RPS/REPO record/XML layouts are not recovered, so the module exposes
    // the explicit I error rather than a fabricated parser.
    #[test]
    fn rps_layout_explicit_i() {
        let e = RpsLayoutError;
        assert_eq!(e, RpsLayoutError);
        assert!(e.to_string().contains("not recovered (I)"), "{e}");
        let _: &dyn std::error::Error = &e;
    }
}
