//! Checkers: each looks at one fetched page and reports what is wrong with it.
//! See `docs/plan.md`, section 4.
//!
//! A checker is a plain function over the [`PageContext`]. The document is
//! parsed once and shared. Checkers do no I/O and keep no state.

pub mod content;
pub mod http;
pub mod indexing;
pub mod php;
pub mod source;
pub mod typo3;
pub mod wordpress;

use regex::Regex;
use scraper::Html;
use url::Url;

use crate::crawl::fetch::{FetchError, Fetched};
use crate::crawl::links::UrlRules;
use crate::issues::Finding;
use crate::site::SiteSettings;

/// Longest piece of page text that is copied into the details of an issue.
pub const MAX_MATCH_CHARS: usize = 300;

/// The site settings the checkers work with.
#[derive(Debug, Clone, Default)]
pub struct CheckSettings {
    /// A development or staging site: `noindex` is normal, indexable is not.
    pub expect_noindex: bool,
    /// The site's own error texts.
    pub error_patterns: Vec<Regex>,
    /// Kinds that are not reported for this site.
    pub disabled: Vec<String>,
}

impl CheckSettings {
    pub fn new(expect_noindex: bool, settings: &SiteSettings) -> Self {
        Self {
            expect_noindex,
            // Patterns are checked when the settings are saved.
            error_patterns: settings
                .error_patterns
                .iter()
                .filter_map(|pattern| Regex::new(pattern).ok())
                .collect(),
            disabled: settings.disabled_checks.clone(),
        }
    }

    pub fn enabled(&self, kind: &str) -> bool {
        !self.disabled.iter().any(|disabled| disabled == kind)
    }
}

/// Everything known about one scanned page.
#[derive(Debug, Clone, Copy)]
pub struct PageContext<'a> {
    pub url: &'a Url,
    pub rules: &'a UrlRules,
    pub settings: &'a CheckSettings,
    /// The final answer: a response, or why there was none.
    pub fetched: &'a Result<Fetched, FetchError>,
    /// Requests it took to get this answer, retries included.
    pub attempts: i64,
    /// The parsed body, if it is HTML.
    pub document: Option<&'a Html>,
}

impl PageContext<'_> {
    pub fn response(&self) -> Option<&Fetched> {
        self.fetched.as_ref().ok()
    }

    pub fn status(&self) -> Option<u16> {
        self.response().map(|response| response.status)
    }

    /// Whether the page answered with a 2xx status.
    pub fn is_success(&self) -> bool {
        self.status()
            .is_some_and(|status| (200..300).contains(&status))
    }

    /// The HTML source, if the response was HTML.
    pub fn body(&self) -> Option<&str> {
        self.response()?.body.as_deref()
    }

    /// Where a 3xx response points to, as an absolute URL.
    pub fn redirect_target(&self) -> Option<Url> {
        let response = self.response()?;
        if !(300..400).contains(&response.status) {
            return None;
        }
        self.url.join(response.location.as_deref()?.trim()).ok()
    }
}

/// A checker adds zero or more findings about the page.
pub type Checker = fn(&PageContext<'_>, &mut Vec<Finding>);

/// All checkers, in the order they run.
const CHECKERS: [Checker; 6] = [
    http::check,
    indexing::check,
    typo3::check,
    php::check,
    wordpress::check,
    content::check,
];

/// Runs all checkers on a page and returns what they found, without the kinds
/// that are switched off for the site.
pub fn run(page: &PageContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for check in CHECKERS {
        check(page, &mut findings);
    }
    findings.retain(|finding| page.settings.enabled(finding.kind));
    findings
}

/// Counts the matches of a pattern and returns the first one, shortened.
pub(crate) fn first_match(pattern: &Regex, text: &str) -> Option<(String, usize)> {
    let first = pattern.find(text)?;
    Some((
        crate::html::excerpt(first.as_str(), MAX_MATCH_CHARS),
        pattern.find_iter(text).count(),
    ))
}

#[cfg(test)]
pub(crate) mod testing {
    //! Helpers for the unit tests of the checkers.

    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

    use super::*;

    pub const ORIGIN: &str = "https://www.example.org";

    /// A response with an HTML body.
    pub fn html(status: u16, body: &str) -> Fetched {
        Fetched {
            status,
            headers: HeaderMap::new(),
            content_type: Some("text/html; charset=utf-8".to_owned()),
            location: None,
            retry_after_s: None,
            body: Some(body.to_owned()),
            cut_off_at: None,
            response_ms: 1,
        }
    }

    /// A response without a body that was read.
    pub fn plain(status: u16, content_type: Option<&str>) -> Fetched {
        Fetched {
            content_type: content_type.map(str::to_owned),
            body: None,
            ..html(status, "")
        }
    }

    pub fn with_header(mut response: Fetched, name: &'static str, value: &str) -> Fetched {
        response.headers.append(
            HeaderName::from_static(name),
            HeaderValue::from_str(value).unwrap(),
        );
        if name == "location" {
            response.location = Some(value.to_owned());
        }
        response
    }

    pub fn rules() -> UrlRules {
        UrlRules::new(ORIGIN, &SiteSettings::default()).unwrap()
    }

    /// Runs `f` with the context of a page at `/seite/` that got this answer.
    pub fn with_page<T>(
        fetched: Result<Fetched, FetchError>,
        settings: &CheckSettings,
        f: impl FnOnce(&PageContext<'_>) -> T,
    ) -> T {
        let url = Url::parse(&format!("{ORIGIN}/seite/")).unwrap();
        let rules = rules();
        let document = fetched
            .as_ref()
            .ok()
            .and_then(|response| response.body.as_deref())
            .map(Html::parse_document);
        f(&PageContext {
            url: &url,
            rules: &rules,
            settings,
            fetched: &fetched,
            attempts: 1,
            document: document.as_ref(),
        })
    }

    /// What all checkers find on a page with this answer.
    pub fn findings(
        fetched: Result<Fetched, FetchError>,
        settings: &CheckSettings,
    ) -> Vec<Finding> {
        with_page(fetched, settings, run)
    }

    /// The kinds all checkers find on a page with this answer, sorted.
    pub fn kinds(fetched: Result<Fetched, FetchError>) -> Vec<&'static str> {
        let mut kinds: Vec<_> = findings(fetched, &CheckSettings::default())
            .into_iter()
            .map(|finding| finding.kind)
            .collect();
        kinds.sort_unstable();
        kinds
    }

    /// A complete, ordinary page around the given body content.
    pub fn page(content: &str) -> String {
        format!(
            "<!doctype html><html><head><title>Seite</title></head>\
             <body><h1>Seite</h1>{content}</body></html>"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use crate::issues::kind;

    #[test]
    fn an_ordinary_page_has_no_findings() {
        assert!(kinds(Ok(html(200, &page("<p>Hallo</p>")))).is_empty());
    }

    #[test]
    fn disabled_kinds_are_not_reported() {
        let settings = CheckSettings {
            disabled: vec![kind::NOT_FOUND.to_owned()],
            ..CheckSettings::default()
        };
        assert!(findings(Ok(plain(404, None)), &settings).is_empty());
    }

    #[test]
    fn several_checkers_can_report_on_one_page() {
        let body = page("<p>Oops, an error occurred! Code: 2026120409</p>");
        assert_eq!(
            kinds(Ok(html(500, &body))),
            [kind::HTTP_5XX, kind::TYPO3_OOPS]
        );
    }
}
