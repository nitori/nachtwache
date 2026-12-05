//! Issues: what the checkers find, how findings open and resolve issues, and
//! the ignore rules that silence intended ones. See `docs/plan.md`, section 2 and 4.

pub mod ignore;
pub mod sync;

use std::str::FromStr;

use serde::Serialize;
use serde_json::Value;

/// How serious an issue is. `Info` issues are tags without being problems.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub const ALL: [Severity; 3] = [Self::Error, Self::Warning, Self::Info];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

impl FromStr for Severity {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|severity| severity.as_str() == s)
            .ok_or_else(|| "must be one of `error`, `warning`, `info`".to_owned())
    }
}

impl TryFrom<String> for Severity {
    type Error = String;

    fn try_from(value: String) -> Result<Self, String> {
        value.parse()
    }
}

/// The kinds of issues. A kind is also the tag a page carries while such an
/// issue is open on it.
pub mod kind {
    // About the page itself.
    pub const NOT_FOUND: &str = "not_found";
    pub const HTTP_4XX: &str = "http_4xx";
    pub const HTTP_5XX: &str = "http_5xx";
    pub const FETCH_FAILED: &str = "fetch_failed";
    pub const REDIRECT: &str = "redirect";
    pub const REDIRECT_EXTERNAL: &str = "redirect_external";
    pub const NOINDEX: &str = "noindex";
    pub const INDEXABLE: &str = "indexable";
    pub const CANONICAL_EXTERNAL: &str = "canonical_external";
    pub const TYPO3_OOPS: &str = "typo3_oops";
    pub const TYPO3_T3_LINK: &str = "typo3_t3_link";
    pub const TYPO3_EXCEPTION: &str = "typo3_exception";
    pub const PHP_ERROR: &str = "php_error";
    pub const WP_CRITICAL_ERROR: &str = "wp_critical_error";
    pub const WP_DB_ERROR: &str = "wp_db_error";
    pub const CUSTOM_PATTERN: &str = "custom_pattern";
    pub const EMPTY_PAGE: &str = "empty_page";
    pub const PAGE_TOO_LARGE: &str = "page_too_large";
    pub const NOT_HTML: &str = "not_html";

    // About a link on the page; found when the link's target is scanned.
    pub const BROKEN_LINK: &str = "broken_link";
    pub const LINK_TO_REDIRECT: &str = "link_to_redirect";
    pub const LINK_NOT_CANONICAL: &str = "link_not_canonical";

    // About the site as a whole.
    pub const SITE_UNREACHABLE: &str = "site_unreachable";
    pub const ORIGIN_REDIRECT: &str = "origin_redirect";
    pub const ROBOTS_DISALLOW_ALL: &str = "robots_disallow_all";
    pub const SITEMAP_INVALID: &str = "sitemap_invalid";

    /// The kinds only an issue about the site as a whole can have. The link
    /// kinds can be site-level too, when the "link" is a sitemap entry.
    pub const SITE_KINDS: [&str; 4] = [
        SITE_UNREACHABLE,
        ORIGIN_REDIRECT,
        ROBOTS_DISALLOW_ALL,
        SITEMAP_INVALID,
    ];

    /// Whether `name` is a kind of issue at all. Any kind can be switched off
    /// per site (`disabled_checks`).
    pub fn is_known(name: &str) -> bool {
        PAGE_KINDS.contains(&name) || SITE_KINDS.contains(&name)
    }

    /// Every kind an issue on a page can have. These can be silenced with
    /// ignore rules.
    pub const PAGE_KINDS: [&str; 22] = [
        NOT_FOUND,
        HTTP_4XX,
        HTTP_5XX,
        FETCH_FAILED,
        REDIRECT,
        REDIRECT_EXTERNAL,
        NOINDEX,
        INDEXABLE,
        CANONICAL_EXTERNAL,
        TYPO3_OOPS,
        TYPO3_T3_LINK,
        TYPO3_EXCEPTION,
        PHP_ERROR,
        WP_CRITICAL_ERROR,
        WP_DB_ERROR,
        CUSTOM_PATTERN,
        EMPTY_PAGE,
        PAGE_TOO_LARGE,
        NOT_HTML,
        BROKEN_LINK,
        LINK_TO_REDIRECT,
        LINK_NOT_CANONICAL,
    ];

    /// The `PAGE_KINDS` entry equal to `name`, if there is one.
    pub fn page_kind(name: &str) -> Option<&'static str> {
        PAGE_KINDS.into_iter().find(|kind| *kind == name)
    }
}

/// One thing a checker found. Findings of one scan are compared with the open
/// issues: new ones open an issue, known ones refresh it, missing ones resolve it.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub kind: &'static str,
    pub severity: Severity,
    /// Tells apart several findings of one kind on one page, e.g. the target
    /// of a broken link. Empty when there can only be one.
    pub fingerprint: String,
    pub message: String,
    /// Kind-specific data for the API: status, matched text, target, …
    pub details: Value,
}

impl Finding {
    pub fn new(kind: &'static str, severity: Severity, message: impl Into<String>) -> Self {
        Self {
            kind,
            severity,
            fingerprint: String::new(),
            message: message.into(),
            details: Value::Object(Default::default()),
        }
    }

    pub fn error(kind: &'static str, message: impl Into<String>) -> Self {
        Self::new(kind, Severity::Error, message)
    }

    pub fn warning(kind: &'static str, message: impl Into<String>) -> Self {
        Self::new(kind, Severity::Warning, message)
    }

    pub fn info(kind: &'static str, message: impl Into<String>) -> Self {
        Self::new(kind, Severity::Info, message)
    }

    pub fn details(mut self, details: Value) -> Self {
        self.details = details;
        self
    }

    pub fn fingerprint(mut self, fingerprint: impl Into<String>) -> Self {
        self.fingerprint = fingerprint.into();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_names_round_trip() {
        for severity in Severity::ALL {
            assert_eq!(severity.as_str().parse::<Severity>(), Ok(severity));
        }
        assert!("fatal".parse::<Severity>().is_err());
    }

    #[test]
    fn page_kinds_are_looked_up_by_name() {
        assert_eq!(kind::page_kind("noindex"), Some(kind::NOINDEX));
        assert_eq!(kind::page_kind("ok"), None);
        assert_eq!(kind::page_kind("sitemap_invalid"), None);
        assert!(kind::is_known("sitemap_invalid"));
        assert!(kind::is_known("noindex"));
        assert!(!kind::is_known("ok"));
    }

    #[test]
    fn errors_sort_before_warnings_before_info() {
        assert!(Severity::Error < Severity::Warning);
        assert!(Severity::Warning < Severity::Info);
    }
}
