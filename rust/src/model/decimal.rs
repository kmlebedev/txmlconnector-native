use std::fmt;

/// An exact price or quantity: `units` × 10^-`scale`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Decimal {
    /// Unscaled integer value.
    pub units: i64,
    /// Number of decimal places.
    pub scale: u8,
}

impl Decimal {
    /// Builds a decimal from units and scale.
    pub const fn new(units: i64, scale: u8) -> Self {
        Self { units, scale }
    }

    /// Converts the decimal to a float; lossy for long fractions, so it is
    /// only for consumers that need a float (protocol fields encoded as `D`).
    pub fn to_f64(self) -> f64 {
        self.units as f64 / 10f64.powi(i32::from(self.scale))
    }
}

/// Renders the decimal as the DLL does: trailing zeros after the point
/// removed but at least one kept (305.12, 305.0, 0.098, -305.12, 7).
impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut digits = self.units.unsigned_abs().to_string();
        if self.scale > 0 {
            let decimals = usize::from(self.scale);
            if digits.len() <= decimals {
                digits = "0".repeat(decimals - digits.len() + 1) + &digits;
            }
            let (whole, frac) = digits.split_at(digits.len() - decimals);
            let frac = frac.trim_end_matches('0');
            let frac = if frac.is_empty() { "0" } else { frac };
            digits = format!("{whole}.{frac}");
        }
        if self.units < 0 {
            write!(f, "-{digits}")
        } else {
            f.write_str(&digits)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_string() {
        for (d, want) in [
            (Decimal::new(30512, 2), "305.12"),
            (Decimal::new(30500, 2), "305.0"),
            (Decimal::new(98, 3), "0.098"),
            (Decimal::new(-30512, 2), "-305.12"),
            (Decimal::new(7, 0), "7"),
            (Decimal::new(5, 4), "0.0005"),
            (Decimal::new(i64::MIN, 0), "-9223372036854775808"),
        ] {
            assert_eq!(d.to_string(), want, "Decimal{{{},{}}}", d.units, d.scale);
        }
    }

    #[test]
    fn decimal_float64() {
        assert_eq!(Decimal::new(30512, 2).to_f64(), 305.12);
    }
}
