//! Port of `native/model/message.go`.

use super::Timestamp;

/// Message is one `<message>` item of R_MSG (0x01, PDF 4.33, messages.md D/O). Time is the UTC instant (server wall date + the RQ_TIME bias); WallTime is the raw server wall clock, which the DLL prints in `<date>` as HH:MM:SS (the local machine conversion is I). The XML uses WallTime, not Time.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Message {
    /// Time of the event.
    pub time: Timestamp,
    /// Wall time.
    pub wall_time: Timestamp,
    /// Urgent.
    pub urgent: bool,
    /// From.
    pub from: String,
    /// Text.
    pub text: String,
    /// Raw flags: bits 0x01/0x08 = urgent (O); other bits I.
    pub flags: u8,
}

/// Messages is the batch of all R_MSG records of ONE RQ_MAIN reply: the DLL emits one `<messages>` callback per response (O).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Messages {
    /// Items in wire order.
    pub items: Vec<Message>,
}
