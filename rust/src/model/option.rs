//! Port of `native/model/option.go`.

use super::{Symbol, Timestamp};

/// OptionFamily is one R_FAMILY record: the family id is the expiration date in days since 1970-01-01 (S: 20804 = 17.12.2026), also sent back in RQ_FAMILY_STRIKES.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OptionFamily {
    /// Session-local security id.
    pub sec_id: u16,
    /// Family id.
    pub family_id: i32,
    /// UTC midnight of FamilyID.
    pub mat_date: Timestamp,
    /// Lot size.
    pub lot_size: i64,
}

/// OptionFamilies is the list of an underlying, emitted on R_END_OF_FAMILIES like the DLL's single `<option_families>` callback; Families are sorted by date. Text is the R_END_OF_FAMILIES text (empty on success; non-empty is I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OptionFamilies {
    /// Session-local security id.
    pub sec_id: u16,
    /// Underlying.
    pub underlying: Symbol,
    /// Families.
    pub families: Vec<OptionFamily>,
    /// Text.
    pub text: String,
}

/// EndOfFamily is R_END_OF_FAMILY (0x71): the DLL builder emits `<options_failed>` for errors (trigger semantics I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EndOfFamily {
    /// Session-local security id.
    pub sec_id: u16,
    /// Opt code.
    pub opt_code: String,
    /// Code.
    pub code: i64,
    /// Text.
    pub text: String,
}

/// Strike is one R_STRIKES item: Z26 opt_code, B cp, L price (D).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Strike {
    /// Opt code.
    pub opt_code: String,
    /// Cp.
    pub cp: u8,
    /// Price.
    pub price: i64,
}

/// OptionStrikes is the strike list of one expiration (R_STRIKES 0x78: W secid, L family id, strikes, final B), emitted once final is set, sorted by price and then C before P like the DLL (S).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OptionStrikes {
    /// Session-local security id.
    pub sec_id: u16,
    /// Underlying.
    pub underlying: Symbol,
    /// Family id.
    pub family_id: i64,
    /// Mat date.
    pub mat_date: Timestamp,
    /// Items in wire order.
    pub items: Vec<Strike>,
    /// Final.
    pub r#final: u8,
}

/// OptionsRequest is the get_options input (PDF 3.37): a list of option codes.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OptionsRequest {
    /// Opt codes.
    pub opt_codes: Vec<String>,
}

/// Option is one option from the 151/150 reply stream (D form is I); only the identity is modelled for now.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OptionInfo {
    /// Opt code.
    pub opt_code: String,
}

/// OptionsError is the PDF 4.40 `<options_failed>` error. It is not wired into the command path yet: the XML trigger/fields are D-only (options.md I).
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OptionsError {
    /// Code.
    pub code: i64,
    /// Message.
    pub message: String,
}

/// Converts a family id to its expiration date (UTC midnight). Exact for every `i32`, as
/// Go's `time.Unix(int64(id)*86400, 0)`.
pub fn family_date(id: i32) -> Timestamp {
    Timestamp::from_unix_secs(i64::from(id) * 86_400)
}

/// Converts an expiration date to the family id: days since 1970-01-01 of the
/// UTC date, truncated to `i32` as in Go.
pub fn family_id(date: Timestamp) -> i32 {
    date.unix_seconds().div_euclid(86_400) as i32
}

impl std::fmt::Display for OptionsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OptionsError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_date_and_id() {
        // S: 20804 = 17.12.2026.
        let d = family_date(20804);
        assert_eq!(d, Timestamp::from_civil(2026, 12, 17, 0, 0, 0, 0));
        assert_eq!(family_id(d), 20804);
        // Any time of the day maps to the same family.
        let noon = Timestamp::from_civil(2026, 12, 17, 12, 30, 5, 7);
        assert_eq!(family_id(noon), 20804);
    }

    /// Go computes `time.Unix(int64(id)*86400, 0)` in seconds: no id overflows, and the date
    /// round-trips for the whole `i32` range (a nanosecond product overflowed for
    /// |id| > 106751).
    #[test]
    fn family_date_full_i32_range() {
        for id in [i32::MAX, i32::MIN, 106_752, -106_752, 0, -1] {
            let d = family_date(id);
            assert_eq!(d.unix_seconds(), i64::from(id) * 86_400, "{id}");
            assert_eq!(d.subsec_nanos(), 0);
            assert_eq!(family_id(d), id, "{id}");
        }
    }

    #[test]
    fn options_error_displays_message() {
        let e = OptionsError {
            message: "boom".into(),
            ..Default::default()
        };
        assert_eq!(e.to_string(), "boom");
    }
}
