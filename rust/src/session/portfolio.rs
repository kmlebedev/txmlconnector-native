//! Port of `native/session/portfolio.go`: portfolio request types (D, docs/protocol/connect.md,
//! portfolios.md). The request and response layouts are not recovered yet (I): only the ids are
//! pinned, no request is sent until RE completes the formats.

/// RQ_GET_RPSREPO.
pub(crate) const RQ_GET_RPS_REPO: u8 = 82;
/// RQ_MARGIN_POS.
pub(crate) const RQ_MARGIN_POS: u8 = 84;
/// RQ_MARGIN_POS_LIST.
pub(crate) const RQ_MARGIN_POS_LIST: u8 = 85;
/// RQ_FOND_PORTFOLIO.
pub(crate) const RQ_FOND_PORTFOLIO: u8 = 86;

#[cfg(test)]
mod tests {
    use super::*;

    /// Pins the D request type ids (docs/protocol/connect.md, portfolios.md). Payload layouts
    /// are I.
    #[test]
    fn portfolio_request_types() {
        assert_eq!(
            (
                RQ_FOND_PORTFOLIO,
                RQ_MARGIN_POS_LIST,
                RQ_MARGIN_POS,
                RQ_GET_RPS_REPO
            ),
            (86, 85, 84, 82)
        );
    }
}
