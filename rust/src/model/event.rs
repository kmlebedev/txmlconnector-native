//! Port of `native/model/event.go`.

use super::*;

/// A record without a known layout: decoding of the `RQ_MAIN` payload stopped
/// at `offset`, and `payload` holds the tail from the tag byte, so the caller
/// can log or forward it. Polling continues.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UnknownRecord {
    /// The record tag byte.
    pub tag: u8,
    /// Offset of the tag in the `RQ_MAIN` payload.
    pub offset: i64,
    /// The tail of the payload from the tag byte.
    #[cfg_attr(feature = "serde", serde(with = "super::bytes_b64"))]
    pub payload: Vec<u8>,
}

/// Reports a session state change, in the order the DLL emits the
/// `server_status` callbacks: `recover = true` right on the link loss (the
/// reconnect attempts start), then a plain `connected = true` after a
/// successful recovery, or `connected = false` with `err` when the
/// `session_timeout` window expired and the client gave up (the XML client
/// then issues connect again).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ServerStatus {
    /// The session is connected.
    pub connected: bool,
    /// The link was lost and the client is trying to recover it.
    pub recover: bool,
    /// The error text, empty when there is none.
    pub err: String,
}

/// One event `Client::run` delivers from an `RQ_MAIN` reply. The set is closed
/// like the Go `model.Event` interface: one variant per implementation, named
/// after the Go type.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
// Events are moved by value through the client channel; one allocation per
// variant would cost more than the size difference saves.
#[allow(clippy::large_enum_variant)]
pub enum Event {
    /// A [`Candles`] event.
    Candles(Candles),
    /// A [`ClientTrade`] event.
    ClientTrade(ClientTrade),
    /// A [`UnknownRecord`] event.
    UnknownRecord(UnknownRecord),
    /// A [`ServerStatus`] event.
    ServerStatus(ServerStatus),
    /// A [`Trade`] event.
    Trade(Trade),
    /// A [`ClientAccount`] event.
    ClientAccount(ClientAccount),
    /// A [`MoneyPosition`] event.
    MoneyPosition(MoneyPosition),
    /// A [`Union`] event.
    Union(Union),
    /// A [`MarketOrd`] event.
    MarketOrd(MarketOrd),
    /// A [`Leverage`] event.
    Leverage(Leverage),
    /// A [`SecRate`] event.
    SecRate(SecRate),
    /// A [`NewsHeader`] event.
    NewsHeader(NewsHeader),
    /// A [`NewsBody`] event.
    NewsBody(NewsBody),
    /// A [`ClientLimits`] event.
    ClientLimits(ClientLimits),
    /// A [`UnitedLimits`] event.
    UnitedLimits(UnitedLimits),
    /// A [`Order`] event.
    Order(Order),
    /// A [`SecPosition`] event.
    SecPosition(SecPosition),
    /// A [`FortsPosition`] event.
    FortsPosition(FortsPosition),
    /// A [`FortsMoney`] event.
    FortsMoney(FortsMoney),
    /// A [`FortsCollaterals`] event.
    FortsCollaterals(FortsCollaterals),
    /// A [`SpotLimit`] event.
    SpotLimit(SpotLimit),
    /// A [`OptionFamilies`] event.
    OptionFamilies(OptionFamilies),
    /// A [`EndOfFamily`] event.
    EndOfFamily(EndOfFamily),
    /// A [`OptionStrikes`] event.
    OptionStrikes(OptionStrikes),
    /// A [`Quotes`] event.
    Quotes(Quotes),
    /// A [`SecInfoUpdate`] event.
    SecInfoUpdate(SecInfoUpdate),
    /// A [`SecInfo`] event.
    SecInfo(SecInfo),
    /// A [`Quotation`] event.
    Quotation(Quotation),
    /// A [`StopOrder`] event.
    StopOrder(StopOrder),
    /// A [`SecuritiesAdded`] event.
    SecuritiesAdded(SecuritiesAdded),
    /// A [`Message`] event.
    Message(Message),
    /// A [`Messages`] event.
    Messages(Messages),
    /// A [`Tick`] event.
    Tick(Tick),
    /// A [`Ticks`] event.
    Ticks(Ticks),
    /// A [`RPSTradeForExecution`] event.
    RPSTradeForExecution(RPSTradeForExecution),
    /// A [`ExecutionReport`] event.
    ExecutionReport(ExecutionReport),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn event_json_shape() {
        let ev = Event::ServerStatus(ServerStatus {
            connected: true,
            recover: false,
            err: String::new(),
        });
        assert_eq!(
            serde_json::to_value(ev).unwrap(),
            serde_json::json!({"ServerStatus":{"connected":true,"recover":false,"err":""}})
        );
    }

    #[test]
    fn bytes_and_duration_json() {
        let rec = UnknownRecord {
            tag: 0x7f,
            offset: 3,
            payload: vec![1, 2, 3],
        };
        let v = serde_json::to_value(rec).unwrap();
        assert_eq!(v["payload"], "AQID");

        #[derive(serde::Serialize)]
        struct W(#[serde(with = "crate::model::duration_nanos")] Duration);
        let v = serde_json::to_value(W(Duration::from_millis(1))).unwrap();
        assert_eq!(v, serde_json::json!(1_000_000));
    }
}
