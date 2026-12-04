//! Port of `native/client_secinfo.go`: `get_securities_info` from the local catalog and the
//! RQ_SEC_SPEC cache. The cache is filled by `subscribe.rs` (`load_sec_specs`).

use super::Client;
use crate::model::{SecInfo, Symbol};
use crate::{Error, Result};

impl Client {
    /// Renders the `<sec_info>` data of the given symbols from the local catalog and the
    /// RQ_SEC_SPEC cache, exactly like the DLL command get_securities_info: it does not touch
    /// the server. The cache is filled by the RQ_SEC_SPEC request the client sends after every
    /// subscribe, so a security that was never subscribed has no spec and fails.
    pub fn securities_info(&self, symbols: &[Symbol]) -> Result<Vec<SecInfo>> {
        let s = self.lock();
        let Some(catalog) = s.catalog.as_ref() else {
            return Err(Error::NotConnected);
        };
        let mut infos = Vec::with_capacity(symbols.len());
        for symbol in symbols {
            let Some((sec, _)) = catalog.lookup(&symbol.board, &symbol.sec_code) else {
                return Err(Error::InvalidArgument(format!(
                    "transaq: unknown security {symbol}"
                )));
            };
            let Some(spec) = s.sec_specs.get(&sec.sec_id) else {
                // The DLL throws "GetSecSpec returned null" here (I, D).
                return Err(Error::InvalidArgument(format!(
                    "transaq: sec spec for {symbol} is not loaded"
                )));
            };
            infos.push(spec.info(sec));
        }
        Ok(infos)
    }
}
