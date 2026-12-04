//! Port of `native/model/dictionary.go`.

/// Market is one record of the markets section (FUN_1803953e0 "ReadMarkets").
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Market {
    /// Identifier.
    pub id: u8,
    /// Emitted as the `<market>` text.
    pub code: String,
    /// Name.
    pub name: String,
    /// Meaning unknown.
    pub raw: [u8; 4],
}

/// BoardType is one record of FUN_180395820 ("BoardTypesRequest").
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct BoardType {
    /// Identifier.
    pub id: u8,
    /// Name.
    pub name: String,
    /// Text.
    pub text: String,
    /// Raw.
    pub raw: u8,
}

/// Board is one record of FUN_180395b40 ("ReadBoards").
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Board {
    /// Num.
    pub num: u16,
    /// Market id.
    pub market: u8,
    /// Code.
    pub code: String,
    /// Name.
    pub name: String,
    /// Meaning unknown.
    pub word: u16,
    /// Byte1.
    pub byte1: u8,
    /// Text.
    pub text: String,
    /// Byte2.
    pub byte2: u8,
    /// `<type>`: 0 FORTS, 1 T+, 2 T0.
    pub r#type: u8,
}

/// SecType is one record of FUN_180395f70 ("SecTypeRequest").
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SecType {
    /// Identifier.
    pub id: u8,
    /// Short name.
    pub short_name: String,
    /// Name.
    pub name: String,
    /// Raw.
    pub raw: [u8; 3],
}

/// CandleKind is one record of FUN_1803b88b0 ("RQ_CANDLE_KIND").
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CandleKind {
    /// Identifier.
    pub id: u8,
    /// Name.
    pub name: String,
    /// Seconds.
    pub period: i32,
    /// Meaning unknown (259200 for the weekly kind)
    pub extra: i32,
}

/// SymbolColumn is one record of FUN_1803b7ee0 ("RQ_SYMBOL_PARAM").
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SymbolColumn {
    /// Identifier.
    pub id: u8,
    /// Group.
    pub group: u8,
    /// Title.
    pub title: String,
    /// Code.
    pub code: String,
}

/// Startup is the RQ_STARTUP reply: six sections, each terminated by -1 (0xff, or 0xffff for boards), read in the order of FUN_180357e00.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Startup {
    /// Markets.
    pub markets: Vec<Market>,
    /// Word after the markets terminator, stored at +0x6fc.
    pub markets_tail: u16,
    /// Board types.
    pub board_types: Vec<BoardType>,
    /// Boards.
    pub boards: Vec<Board>,
    /// Sec types.
    pub sec_types: Vec<SecType>,
    /// Candle kinds.
    pub candle_kinds: Vec<CandleKind>,
    /// Columns.
    pub columns: Vec<SymbolColumn>,
}

impl Startup {
    /// Finds a board dictionary record by its wire number.
    pub fn board_by_num(&self, num: u16) -> Option<&Board> {
        self.boards.iter().find(|b| b.num == num)
    }

    /// Returns the board code, or `""` when the board is unknown.
    pub fn board_code(&self, num: u16) -> &str {
        self.board_by_num(num).map_or("", |b| b.code.as_str())
    }

    /// Finds a security type dictionary record by its id.
    pub fn sec_type_by_id(&self, id: u8) -> Option<&SecType> {
        self.sec_types.iter().find(|t| t.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_lookups() {
        let s = Startup {
            boards: vec![Board {
                num: 7,
                code: "TQBR".into(),
                ..Default::default()
            }],
            sec_types: vec![SecType {
                id: 3,
                short_name: "SHR".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        assert_eq!(s.board_code(7), "TQBR");
        assert_eq!(s.board_code(8), "");
        assert!(s.board_by_num(8).is_none());
        assert_eq!(
            s.sec_type_by_id(3).map(|t| t.short_name.as_str()),
            Some("SHR")
        );
        assert!(s.sec_type_by_id(4).is_none());
    }
}
