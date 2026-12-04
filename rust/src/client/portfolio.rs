//! Port of `native/client_portfolio.go`: the portfolio commands.
//!
//! The request and response layouts (and the `<portfolios>` element schema) are not recovered
//! yet (portfolios.md: I). The methods return an explicit error instead of fabricating data;
//! the D reply parsers in `records` are ready for the oracle fixtures.

use super::Client;
use crate::model::{
    MCPortfolio, MCPortfolioRequest, PortfolioMCT, PortfolioTPlus, UnitedEquity, UnitedGO,
    UnitedPortfolio,
};
use crate::{Error, Result};

/// The Go `errPortfolioLayout` wrapped with the command name.
fn layout_not_recovered(command: &str) -> Error {
    Error::Unsupported(format!("transaq: {command} layout not recovered (I)"))
}

impl Client {
    /// get_portfolio (RQ_FOND_PORTFOLIO 86): layout I, always an [`Error::Unsupported`].
    pub async fn portfolio_tplus(&self, client: &str) -> Result<PortfolioTPlus> {
        let _ = client;
        Err(layout_not_recovered("get_portfolio"))
    }

    /// get_portfolio_mct: layout I, always an [`Error::Unsupported`].
    pub async fn portfolio_mct(&self, client: &str) -> Result<PortfolioMCT> {
        let _ = client;
        Err(layout_not_recovered("get_portfolio_mct"))
    }

    /// get_mc_portfolio: layout I, always an [`Error::Unsupported`].
    pub async fn mc_portfolio(&self, req: MCPortfolioRequest) -> Result<MCPortfolio> {
        let _ = req;
        Err(layout_not_recovered("get_mc_portfolio"))
    }

    /// get_united_portfolio: layout I, always an [`Error::Unsupported`].
    pub async fn united_portfolio(&self, client: &str, union: &str) -> Result<UnitedPortfolio> {
        let _ = (client, union);
        Err(layout_not_recovered("get_united_portfolio"))
    }

    /// get_united_equity: layout I, always an [`Error::Unsupported`].
    pub async fn united_equity(&self, union: &str) -> Result<UnitedEquity> {
        let _ = union;
        Err(layout_not_recovered("get_united_equity"))
    }

    /// get_united_go: layout I, always an [`Error::Unsupported`].
    pub async fn united_go(&self, union: &str) -> Result<UnitedGO> {
        let _ = union;
        Err(layout_not_recovered("get_united_go"))
    }
}
