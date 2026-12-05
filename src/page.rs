//! Domain types of a page that are shared by the database, the crawler and the API.

use std::str::FromStr;

use serde::Serialize;

/// How a page became known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// From the site's `always_scan` list. Never scrapped.
    Seed,
    /// Linked from its source page.
    Link,
    /// Linked from its source page, but only inside a pagination: it is
    /// another page of the same list. Such a page does not follow the
    /// pagination any further.
    Pagination,
    /// Its source page redirects to it.
    Redirect,
    /// Listed in a sitemap.
    Sitemap,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Seed => "seed",
            Self::Link => "link",
            Self::Pagination => "pagination",
            Self::Redirect => "redirect",
            Self::Sitemap => "sitemap",
        }
    }
}

impl TryFrom<String> for SourceKind {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        [
            Self::Seed,
            Self::Link,
            Self::Pagination,
            Self::Redirect,
            Self::Sitemap,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == value)
        .ok_or_else(|| format!("unknown source kind `{value}`"))
    }
}

/// Where a page is in its scan cycle. Derived, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PageState {
    /// Due for a scan: new, or its rescan time has come.
    Queued,
    /// The request is in flight.
    Fetching,
    /// Hit a temporary fault and waits for the next attempt.
    Retrying,
    /// Scanned and not due yet.
    Done,
}

impl PageState {
    pub const ALL: [PageState; 4] = [Self::Queued, Self::Fetching, Self::Retrying, Self::Done];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Fetching => "fetching",
            Self::Retrying => "retrying",
            Self::Done => "done",
        }
    }
}

impl FromStr for PageState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| format!("unknown page state `{s}`"))
    }
}

impl TryFrom<String> for PageState {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for state in PageState::ALL {
            assert_eq!(state.as_str().parse::<PageState>(), Ok(state));
        }
        assert!("pending".parse::<PageState>().is_err());

        for kind in ["seed", "link", "redirect", "sitemap"] {
            assert_eq!(
                SourceKind::try_from(kind.to_owned()).unwrap().as_str(),
                kind
            );
        }
        assert!(SourceKind::try_from("magic".to_owned()).is_err());
    }
}
