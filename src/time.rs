//! Time handling. The database stores unix seconds; the API speaks RFC 3339.

use jiff::Timestamp;
use serde::{Serialize, Serializer};

/// Seconds since the unix epoch, as stored in the database.
pub type UnixSeconds = i64;

/// The current time in unix seconds.
pub fn now() -> UnixSeconds {
    Timestamp::now().as_second()
}

/// Reads an RFC 3339 time (`2026-12-04T16:20:00Z`, any offset).
pub fn parse_rfc3339(value: &str) -> Option<UnixSeconds> {
    value.parse::<Timestamp>().ok().map(Timestamp::as_second)
}

/// A point in time that serializes as RFC 3339 in UTC (`2026-12-04T16:20:00Z`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ApiTime(pub UnixSeconds);

impl ApiTime {
    /// Converts an optional database value.
    pub fn opt(seconds: Option<UnixSeconds>) -> Option<Self> {
        seconds.map(Self)
    }
}

impl From<UnixSeconds> for ApiTime {
    fn from(seconds: UnixSeconds) -> Self {
        Self(seconds)
    }
}

impl std::fmt::Display for ApiTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Out-of-range values can't come from `now()`; clamp instead of failing.
        let ts = Timestamp::from_second(self.0).unwrap_or(if self.0 < 0 {
            Timestamp::MIN
        } else {
            Timestamp::MAX
        });
        write!(f, "{ts}")
    }
}

impl Serialize for ApiTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_as_rfc3339_utc() {
        assert_eq!(ApiTime(0).to_string(), "1970-01-01T00:00:00Z");
        assert_eq!(ApiTime(1_796_401_200).to_string(), "2026-12-04T16:20:00Z");
    }

    #[test]
    fn parses_rfc3339_with_any_offset() {
        assert_eq!(parse_rfc3339("2026-12-04T16:20:00Z"), Some(1_796_401_200));
        assert_eq!(
            parse_rfc3339("2026-12-04T17:20:00+01:00"),
            Some(1_796_401_200)
        );
        assert_eq!(parse_rfc3339("2026-12-04"), None);
        assert_eq!(parse_rfc3339("gestern"), None);
    }

    #[test]
    fn serializes_as_string() {
        let json = serde_json::to_string(&ApiTime(0)).unwrap();
        assert_eq!(json, "\"1970-01-01T00:00:00Z\"");
    }

    #[test]
    fn now_is_recent() {
        assert!(now() > 1_700_000_000);
    }
}
