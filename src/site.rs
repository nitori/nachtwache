//! Domain types of a site that are shared by the database and the API.

use std::collections::BTreeMap;
use std::str::FromStr;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::issues::kind;

/// What a site is currently doing. Derived from stored columns, never stored
/// itself (see the `site_overview` view).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteState {
    /// Pages that were never scanned are waiting: scanning at the fast pace.
    Discovering,
    /// Known pages are due and being scanned again.
    Crawling,
    /// Nothing is due.
    Idle,
    /// Scanning at a reduced pace after 429s or server errors.
    Throttled,
    /// Stopped through the API until started again.
    Stopped,
}

impl SiteState {
    pub const ALL: [SiteState; 5] = [
        Self::Discovering,
        Self::Crawling,
        Self::Idle,
        Self::Throttled,
        Self::Stopped,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Discovering => "discovering",
            Self::Crawling => "crawling",
            Self::Idle => "idle",
            Self::Throttled => "throttled",
            Self::Stopped => "stopped",
        }
    }
}

impl FromStr for SiteState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| format!("unknown site state `{s}`"))
    }
}

impl TryFrom<String> for SiteState {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

/// The per-site settings a user can change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteSettings {
    /// Lower bound of the pause between two requests to the site, in seconds,
    /// while known pages are scanned again.
    pub interval_min_s: i64,
    /// Upper bound of that pause.
    pub interval_max_s: i64,
    /// The same two bounds while the site has pages that were never scanned:
    /// a new site is worked through quickly, the daily rescans go slowly.
    pub discover_interval_min_s: i64,
    pub discover_interval_max_s: i64,
    /// Safety cap on the number of pages kept for the site.
    pub max_pages: i64,
    /// Regexes on path + query; matching URLs are not crawled.
    pub exclude_patterns: Vec<String>,
    /// Query parameters that don't make a different page, e.g. `utm_*`.
    pub ignore_query_params: Vec<String>,
    /// Extra regexes whose match in a page is reported as an error.
    pub error_patterns: Vec<String>,
    /// Kinds of issues that are not reported for this site.
    pub disabled_checks: Vec<String>,
    /// Additional recipients of the digest for this site.
    pub notify_emails: Vec<String>,
}

impl Default for SiteSettings {
    fn default() -> Self {
        Self {
            interval_min_s: 30,
            interval_max_s: 60,
            discover_interval_min_s: 1,
            discover_interval_max_s: 5,
            max_pages: 5000,
            exclude_patterns: Vec::new(),
            ignore_query_params: Vec::new(),
            error_patterns: Vec::new(),
            disabled_checks: Vec::new(),
            notify_emails: Vec::new(),
        }
    }
}

impl SiteSettings {
    /// The bounds of the pause between two requests: the fast pair while the
    /// site is discovering pages, the slow pair for rescans.
    pub fn interval_bounds(&self, discovering: bool) -> (i64, i64) {
        if discovering {
            (self.discover_interval_min_s, self.discover_interval_max_s)
        } else {
            (self.interval_min_s, self.interval_max_s)
        }
    }
}

/// Field name -> what is wrong with it.
pub type FieldErrors = BTreeMap<String, String>;

impl SiteSettings {
    /// Checks the settings and reports every invalid field under `settings.<name>`.
    pub fn validate(&self, errors: &mut FieldErrors) {
        // 0 is allowed: the site is then crawled as fast as its server answers.
        if self.interval_min_s < 0 {
            errors.insert(
                "settings.interval_min_s".into(),
                "must not be negative".into(),
            );
        }
        if self.interval_max_s < self.interval_min_s {
            errors.insert(
                "settings.interval_max_s".into(),
                "must not be smaller than interval_min_s".into(),
            );
        }
        if self.discover_interval_min_s < 0 {
            errors.insert(
                "settings.discover_interval_min_s".into(),
                "must not be negative".into(),
            );
        }
        if self.discover_interval_max_s < self.discover_interval_min_s {
            errors.insert(
                "settings.discover_interval_max_s".into(),
                "must not be smaller than discover_interval_min_s".into(),
            );
        }
        if self.max_pages < 1 {
            errors.insert("settings.max_pages".into(), "must be at least 1".into());
        }
        check_regexes("settings.exclude_patterns", &self.exclude_patterns, errors);
        check_regexes("settings.error_patterns", &self.error_patterns, errors);
        if let Some(unknown) = self
            .disabled_checks
            .iter()
            .find(|check| !kind::is_known(check))
        {
            errors.insert(
                "settings.disabled_checks".into(),
                format!("`{unknown}` is not a kind of issue"),
            );
        }
        if let Some(bad) = self.notify_emails.iter().find(|e| !looks_like_email(e)) {
            errors.insert(
                "settings.notify_emails".into(),
                format!("`{bad}` is not an email address"),
            );
        }
    }
}

fn check_regexes(field: &str, patterns: &[String], errors: &mut FieldErrors) {
    for pattern in patterns {
        if let Err(err) = Regex::new(pattern) {
            errors.insert(
                field.to_owned(),
                format!("`{pattern}` is not a valid regular expression: {err}"),
            );
            return;
        }
    }
}

fn looks_like_email(value: &str) -> bool {
    match value.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty() && domain.contains('.') && !value.contains(char::is_whitespace)
        }
        None => false,
    }
}

/// Checks and normalizes the paths of an `always_scan` list: each must be a
/// path on the site (`/…`), fragments are dropped, duplicates removed.
pub fn normalize_always_scan(paths: &[String]) -> Result<Vec<String>, String> {
    if paths.is_empty() {
        return Err("must contain at least one path".into());
    }
    let mut normalized: Vec<String> = Vec::with_capacity(paths.len());
    for path in paths {
        let path = path.trim();
        if !path.starts_with('/') || path.starts_with("//") {
            return Err(format!("`{path}` is not a path starting with `/`"));
        }
        let path = path.split('#').next().unwrap_or(path).to_owned();
        if !normalized.contains(&path) {
            normalized.push(path);
        }
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors_of(settings: &SiteSettings) -> FieldErrors {
        let mut errors = FieldErrors::new();
        settings.validate(&mut errors);
        errors
    }

    #[test]
    fn defaults_are_valid() {
        assert!(errors_of(&SiteSettings::default()).is_empty());
    }

    #[test]
    fn intervals_and_limits_are_checked() {
        let settings = SiteSettings {
            interval_min_s: -1,
            interval_max_s: -2,
            max_pages: 0,
            ..SiteSettings::default()
        };
        let errors = errors_of(&settings);
        assert!(errors.contains_key("settings.interval_min_s"));
        assert!(errors.contains_key("settings.interval_max_s"));
        assert!(errors.contains_key("settings.max_pages"));

        let errors = errors_of(&SiteSettings {
            discover_interval_min_s: 5,
            discover_interval_max_s: 1,
            ..SiteSettings::default()
        });
        assert!(errors.contains_key("settings.discover_interval_max_s"));
        let errors = errors_of(&SiteSettings {
            discover_interval_min_s: -1,
            ..SiteSettings::default()
        });
        assert!(errors.contains_key("settings.discover_interval_min_s"));
    }

    #[test]
    fn a_discovering_site_uses_the_fast_bounds() {
        let settings = SiteSettings::default();
        assert_eq!(settings.interval_bounds(true), (1, 5));
        assert_eq!(settings.interval_bounds(false), (30, 60));
    }

    #[test]
    fn bad_regex_is_reported() {
        let settings = SiteSettings {
            exclude_patterns: vec!["^/ok/".into(), "(unclosed".into()],
            ..SiteSettings::default()
        };
        let errors = errors_of(&settings);
        assert!(errors["settings.exclude_patterns"].contains("(unclosed"));
    }

    #[test]
    fn bad_email_is_reported() {
        let settings = SiteSettings {
            notify_emails: vec!["ops@example.org".into(), "nope".into()],
            ..SiteSettings::default()
        };
        assert!(errors_of(&settings).contains_key("settings.notify_emails"));
    }

    #[test]
    fn state_round_trips_through_its_name() {
        for state in SiteState::ALL {
            assert_eq!(state.as_str().parse::<SiteState>(), Ok(state));
        }
        assert!("running".parse::<SiteState>().is_err());
    }

    #[test]
    fn always_scan_is_normalized() {
        let paths = vec!["/".to_owned(), " /a/#top".to_owned(), "/a/".to_owned()];
        assert_eq!(normalize_always_scan(&paths).unwrap(), ["/", "/a/"]);
    }

    #[test]
    fn always_scan_rejects_non_paths_and_empty_lists() {
        assert!(normalize_always_scan(&[]).is_err());
        assert!(normalize_always_scan(&["produkte/".to_owned()]).is_err());
        assert!(normalize_always_scan(&["https://example.org/".to_owned()]).is_err());
        assert!(normalize_always_scan(&["//evil.example/".to_owned()]).is_err());
    }
}
