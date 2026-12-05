//! Port of `native/client_options.go`: the options API. The request payloads are D+O; the data
//! forms are D-only (options.md I): the client returns the state collected from RQ_MAIN
//! 0x6f/0x78 and marks mappings that are not recovered.

use super::Client;
use crate::model::{OptionFamily, OptionInfo, OptionsRequest, Symbol, Timestamp, family_id};
use crate::session::{OPTIONS_MIN_PROTOCOL, unsupported_request};
use crate::{Error, Result};

impl Client {
    /// The security id of an underlying, or the DLL "instrument not found" text.
    fn option_sec_id(&self, underlying: &Symbol) -> Result<u16> {
        let s = self.lock();
        let Some(catalog) = s.catalog.as_ref() else {
            return Err(Error::NotConnected);
        };
        match catalog.lookup(&underlying.board, &underlying.sec_code) {
            Some((sec, _)) => Ok(sec.sec_id),
            None => Err(Error::InvalidArgument(format!(
                "Инструмент не найден ('seccode'={}, 'board'={})",
                underlying.sec_code, underlying.board
            ))),
        }
    }

    /// Whether the server protocol passes the DLL gate of RQ_FAMILY_STRIKES and
    /// RQ_CERTAIN_OPTIONS (protocol 0x45 and above).
    fn options_supported(&self) -> bool {
        self.lock().info.protocol >= OPTIONS_MIN_PROTOCOL
    }

    /// Runs get_option_families: RQ_OPTION_FAMILIES 149 (O payload). The families arrive as
    /// 0x6f RQ_MAIN records (D, XML I) and are reported as
    /// [`Event::OptionFamilies`](crate::model::Event::OptionFamilies) once complete; the
    /// returned list is what the client has stored for the underlying so far, by date.
    pub async fn option_families(&self, underlying: Symbol) -> Result<Vec<OptionFamily>> {
        let sec_id = self.option_sec_id(&underlying)?;
        self.inner.conn.option_families(sec_id).await?;
        Ok(self.lock().events.sorted_families(sec_id))
    }

    /// Runs get_family_strikes: RQ_FAMILY_STRIKES (153) with the underlying secid and the family
    /// id, which is the expiration date in days (S: `395c 421405` for SiZ6, 17.12.2026). The
    /// strikes arrive as R_STRIKES and are reported as
    /// [`Event::OptionStrikes`](crate::model::Event::OptionStrikes). Below protocol 0x45 the
    /// DLL refuses, and so does this: see [`Error::is_unsupported_request`].
    pub async fn family_strikes(&self, underlying: Symbol, mat_date: Timestamp) -> Result<()> {
        if !self.options_supported() {
            return Err(unsupported_request());
        }
        let sec_id = self.option_sec_id(&underlying)?;
        self.inner
            .conn
            .family_strikes(sec_id, i64::from(family_id(mat_date)))
            .await
    }

    /// Runs get_options: RQ_CERTAIN_OPTIONS 151 with the Z25 opt_code list (D). The option data
    /// records are D/I, so only the request and its result are modelled; the returned list is
    /// empty until RE/S fills it (I). Below protocol 0x45 the DLL refuses, and so does this: see
    /// [`Error::is_unsupported_request`].
    pub async fn options(&self, req: OptionsRequest) -> Result<Vec<OptionInfo>> {
        if req.opt_codes.is_empty() {
            return Err(Error::InvalidArgument("No seccodes found".into()));
        }
        if !self.options_supported() {
            return Err(unsupported_request());
        }
        self.inner.conn.certain_options(req.opt_codes).await?;
        Ok(Vec::new())
    }
}
