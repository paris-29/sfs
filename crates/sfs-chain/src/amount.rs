//! Token amounts. Stellar assets have seven decimals.

use crate::{Error, Result};

const UNIT: i128 = 10_000_000;
pub const MIB: u64 = 1024 * 1024;

pub fn format_amount(n: i128) -> String {
    let sign = if n < 0 { "-" } else { "" };
    let n = n.unsigned_abs();
    let unit = UNIT.unsigned_abs();
    let text = format!("{sign}{}.{:07}", n / unit, n % unit);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Parses a non-negative decimal amount without going through floats.
pub fn parse_amount(text: &str) -> Result<i128> {
    let bad = || Error::Input(format!("{text:?} is not an amount"));
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(fraction) || fraction.len() > 7 {
        return Err(bad());
    }
    let whole: i128 = whole.parse().map_err(|_| bad())?;
    let fraction: i128 = format!("{fraction:0<7}").parse().map_err(|_| bad())?;
    whole
        .checked_mul(UNIT)
        .and_then(|n| n.checked_add(fraction))
        .ok_or_else(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts() {
        for (text, n) in [
            ("0", 0),
            ("1", UNIT),
            ("0.0000001", 1),
            ("12.5", 125_000_000),
        ] {
            assert_eq!(parse_amount(text).unwrap(), n);
            assert_eq!(format_amount(n), text);
        }
        assert_eq!(format_amount(-5), "-0.0000005");
        assert_eq!(format_amount(100 * UNIT), "100");
        for bad in ["", ".5", "-1", "1.00000001", "1e5", "1,5", "+1"] {
            assert!(parse_amount(bad).is_err(), "{bad:?}");
        }
    }
}
