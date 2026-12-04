//! Port of `native/client_service.go`: the service commands and the cached service data.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::Client;
use crate::model::Market;
use crate::{Error, Result};

/// A signed time difference. Go's `time.Duration` can be negative and `std::time::Duration`
/// cannot, so the sign is kept next to the magnitude.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TimeDiff {
    /// The difference is below zero (the server clock is behind the local one).
    pub negative: bool,
    /// The magnitude of the difference.
    pub abs: Duration,
}

impl TimeDiff {
    /// Builds a difference from signed whole seconds.
    pub fn from_secs(secs: i64) -> Self {
        Self {
            negative: secs < 0,
            abs: Duration::from_secs(secs.unsigned_abs()),
        }
    }

    /// The difference in signed whole seconds (the `diff` attribute of the DLL result).
    pub fn signed_secs(&self) -> i64 {
        let secs = i64::try_from(self.abs.as_secs()).unwrap_or(i64::MAX);
        if self.negative { -secs } else { secs }
    }
}

impl Client {
    /// The DLL's `get_servtime_difference`: sends RQ_TIME and returns the server wall clock
    /// minus the local wall clock at that moment (RE-2: -7200 s on a UTC+5 host against the MSK
    /// server), so that a caller can correct the local time by the server one. Both sides are
    /// wall clocks compared as fake UTC instants built from their calendar components: the
    /// server value the DLL receives is a Windows SYSTEMTIME with no zone, encoded as Unix
    /// seconds. Comparing it with the UTC clock would mix in the host offset and give a wrong
    /// difference outside UTC.
    ///
    /// The local wall clock is the UTC clock shifted by
    /// [`ClientConfig::local_utc_offset_secs`](crate::ClientConfig::local_utc_offset_secs) (0
    /// when unset): the standard library has no time zone database.
    ///
    /// Unlike the DLL, which keeps a ring of samples and applies the RQL correction with a
    /// 3/2/1 weighted average (docs/protocol/commands.md), this is the instant difference of
    /// one RQ_TIME reply in whole seconds; the difference is documented and accepted for the
    /// native connector.
    pub async fn server_time_difference(&self) -> Result<TimeDiff> {
        let st = self.inner.conn.time().await?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or_else(|e| -(e.duration().as_secs() as i64), |d| d.as_secs() as i64);
        let local_wall = now + i64::from(self.inner.cfg.local_utc_offset_secs.unwrap_or(0));
        let diff = st
            .wall
            .unix_seconds()
            .checked_sub(local_wall)
            .ok_or_else(|| Error::Protocol("server time difference overflows".into()))?;
        Ok(TimeDiff::from_secs(diff))
    }

    /// The SID from the RQ_PWD reply, the server id the DLL reports in `server_status`
    /// (`get_server_id` answers it from the cache).
    pub fn server_id(&self) -> i32 {
        i32::from(self.lock().info.sid)
    }

    /// A copy of the market dictionary from RQ_STARTUP, the data the DLL's `get_markets`
    /// command answers from its cache.
    pub fn markets(&self) -> Vec<Market> {
        self.lock()
            .catalog
            .as_ref()
            .map(|c| c.startup().markets.clone())
            .unwrap_or_default()
    }
}
