//! Port of `native/model/portfolio.go`.

/// PortfolioTPlus is the preliminary RQ_FOND_PORTFOLIO (86) reply: the D inventory reads 2 packed-G followed by 7 W (docs/protocol/portfolios.md, I). The field meanings and the `<portfolio_tplus>` schema are not recovered.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PortfolioTPlus {
    /// Raw g.
    pub raw_g: [i64; 2],
    /// Raw w.
    pub raw_w: [u16; 7],
}

/// PortfolioMct is a placeholder for get_portfolio_mct: its exchange/XML schema is not recovered (I), so no fields are fabricated.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PortfolioMct {}

/// McPortfolioRequest are the PDF 3.30 command attributes (client/union/ currency/asset/money/depo/registers/maxbs); the request payload is I.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct McPortfolioRequest {
    /// Client code.
    pub client: String,
    /// Union code.
    pub union: String,
    /// Currency code.
    pub currency: String,
    /// Asset.
    pub asset: String,
    /// Money.
    pub money: bool,
    /// Depo.
    pub depo: bool,
    /// Registers.
    pub registers: bool,
    /// Max bs.
    pub max_bs: bool,
}

/// McPortfolio is a placeholder for get_mc_portfolio (schema I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct McPortfolio {}

/// UnitedPortfolio is a placeholder for get_united_portfolio (schema I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UnitedPortfolio {}

/// UnitedEquity is a placeholder for get_united_equity (schema I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UnitedEquity {}

/// UnitedGo is a placeholder for get_united_go (schema I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UnitedGo {}

/// MarginPos is the preliminary RQ_MARGIN_POS (84) reply: the ~19 fields are read in the D order but their meanings are I.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MarginPos {
    /// G1.
    pub g1: i64,
    /// G2.
    pub g2: i64,
    /// W1.
    pub w1: u16,
    /// W2.
    pub w2: u16,
    /// W3.
    pub w3: u16,
    /// G3.
    pub g3: i64,
    /// G4.
    pub g4: i64,
    /// G5.
    pub g5: i64,
    /// G6.
    pub g6: i64,
    /// W4.
    pub w4: u16,
    /// W5.
    pub w5: u16,
    /// W6.
    pub w6: u16,
    /// W7.
    pub w7: u16,
    /// B1.
    pub b1: u8,
    /// G7.
    pub g7: i64,
    /// G8.
    pub g8: i64,
    /// G9.
    pub g9: i64,
    /// Raw tail.
    #[cfg_attr(feature = "serde", serde(with = "super::bytes_b64"))]
    pub raw_tail: Vec<u8>,
}
