use std::fmt;

/// Identifies a security on a board, the stable key across sessions
/// (the session-local secid is not).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Symbol {
    /// Trading board identifier.
    pub board: String,
    /// Security code on the board.
    pub sec_code: String,
}

impl Symbol {
    /// Builds a symbol from a board and a security code.
    pub fn new(board: impl Into<String>, sec_code: impl Into<String>) -> Self {
        Self {
            board: board.into(),
            sec_code: sec_code.into(),
        }
    }
}

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.board, self.sec_code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_display() {
        assert_eq!(Symbol::new("TQBR", "SBER").to_string(), "TQBR:SBER");
    }
}
