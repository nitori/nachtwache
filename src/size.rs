//! Sizes in bytes as people write them: `5M`, `512K`, `5000000`.
//!
//! The units are the binary ones, as in PHP and nginx settings: `K` is 1024
//! bytes, `M` is 1024 K, `G` is 1024 M.

use serde::{Deserialize, Deserializer};

const UNITS: [(&str, usize); 3] = [("G", 1 << 30), ("M", 1 << 20), ("K", 1 << 10)];

/// Parses `5M`, `5 MB`, `512k`, `1.5M` or a plain number of bytes.
pub fn parse(text: &str) -> Result<usize, String> {
    let invalid = || format!("`{text}` is not a size like `5M`, `512K` or a number of bytes");

    let upper = text.trim().to_ascii_uppercase();
    let upper = upper
        .strip_suffix("IB")
        .or_else(|| upper.strip_suffix('B'))
        .unwrap_or(&upper);
    let (number, factor) = UNITS
        .iter()
        .find_map(|(unit, factor)| Some((upper.strip_suffix(unit)?, *factor)))
        .unwrap_or((upper, 1));

    let number: f64 = number.trim().parse().map_err(|_| invalid())?;
    let bytes = number * factor as f64;
    if !number.is_finite() || number < 0.0 || bytes > usize::MAX as f64 {
        return Err(invalid());
    }
    Ok(bytes.round() as usize)
}

/// Writes a size the short way: `5 MB`, `512 KB`, `1.5 MB`, `300 bytes`.
pub fn format(bytes: usize) -> String {
    for (unit, factor) in UNITS {
        if bytes >= factor {
            let value = bytes as f64 / factor as f64;
            let text = format!("{value:.1}");
            return format!("{} {unit}B", text.trim_end_matches(".0"));
        }
    }
    format!("{bytes} bytes")
}

/// For a config field: accepts a number of bytes or a text like `5M`.
pub fn deserialize<'de, D>(deserializer: D) -> Result<usize, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum NumberOrText {
        Number(u64),
        Text(String),
    }

    match NumberOrText::deserialize(deserializer)? {
        NumberOrText::Number(bytes) => usize::try_from(bytes).map_err(serde::de::Error::custom),
        NumberOrText::Text(text) => parse(&text).map_err(serde::de::Error::custom),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_with_and_without_units() {
        assert_eq!(parse("5000000"), Ok(5_000_000));
        assert_eq!(parse("5M"), Ok(5 * 1024 * 1024));
        assert_eq!(parse("5m"), Ok(5 * 1024 * 1024));
        assert_eq!(parse(" 5 MB "), Ok(5 * 1024 * 1024));
        assert_eq!(parse("5MiB"), Ok(5 * 1024 * 1024));
        assert_eq!(parse("512K"), Ok(512 * 1024));
        assert_eq!(parse("1.5M"), Ok(1024 * 1024 * 3 / 2));
        assert_eq!(parse("1G"), Ok(1 << 30));
        assert_eq!(parse("300B"), Ok(300));
        assert_eq!(parse("0"), Ok(0));
    }

    #[test]
    fn nonsense_is_rejected() {
        for text in ["", "M", "five", "5X", "-1M", "5 M M", "1e999G"] {
            assert!(parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn sizes_are_written_the_short_way() {
        assert_eq!(format(5 * 1024 * 1024), "5 MB");
        assert_eq!(format(1024 * 1024 * 3 / 2), "1.5 MB");
        assert_eq!(format(512 * 1024), "512 KB");
        assert_eq!(format(300), "300 bytes");
        assert_eq!(format(2 << 30), "2 GB");
    }
}
