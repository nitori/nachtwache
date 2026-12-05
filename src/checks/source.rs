//! What the scan of a page says about the page it was found on: that page
//! links to something broken, to a redirect, or to a URL that is not the
//! canonical one. These findings become issues on the source page.

use serde_json::json;
use url::Url;

use crate::crawl::links::{Target, UrlRules};
use crate::issues::{Finding, kind};
use crate::page::SourceKind;

/// The scanned page, as far as its source is concerned.
#[derive(Debug, Clone, Copy)]
pub struct ScannedTarget<'a> {
    pub page_id: i64,
    pub path: &'a str,
    pub status: Option<u16>,
    /// Where it redirects to, if it does.
    pub redirect_to: Option<&'a Url>,
    pub canonical: Option<&'a Url>,
}

/// Findings for the source page of `target`. `source_kind` says how the source
/// leads to it: through a link or by redirecting.
///
/// Each finding carries the target's path as its fingerprint, so that one
/// page can have several of a kind and a single one can be ignored.
pub fn findings(
    source_kind: SourceKind,
    target: &ScannedTarget<'_>,
    rules: &UrlRules,
) -> Vec<Finding> {
    let leads = match source_kind {
        SourceKind::Link | SourceKind::Pagination => "Links to",
        SourceKind::Redirect => "Redirects to",
        // Not a page: these findings are about the site as a whole.
        SourceKind::Sitemap => "The sitemap lists",
        // Seeds have no source.
        SourceKind::Seed => return Vec::new(),
    };
    let path = target.path;
    let mut findings = Vec::new();

    // Denied access (401/403) is usually intended and reported on the page itself.
    if let Some(status) = target.status
        && status >= 400
        && !matches!(status, 401 | 403)
    {
        findings.push(
            Finding::error(
                kind::BROKEN_LINK,
                format!("{leads} {path}, which returns {status}"),
            )
            .details(json!({
                "target": path,
                "target_page_id": target.page_id,
                "status": status,
            })),
        );
    }

    // The next two are about how a link is written. A redirect chain is
    // visible on the redirecting pages themselves.
    if source_kind != SourceKind::Redirect {
        if let (Some(status), Some(redirect_to)) = (target.status, target.redirect_to) {
            let redirects_to = site_path(redirect_to, rules);
            findings.push(
                Finding::warning(
                    kind::LINK_TO_REDIRECT,
                    format!("{leads} {path}, which redirects to {redirects_to}"),
                )
                .details(json!({
                    "link": path,
                    "target_page_id": target.page_id,
                    "status": status,
                    "redirects_to": redirects_to,
                })),
            );
        }

        if let Some(canonical) = target.canonical
            && let Target::Internal(canonical) = rules.classify(canonical.clone())
            // Tracking parameters and the like don't make a link wrong.
            && rules.canonical_form(&canonical) != rules.canonical_form(path)
        {
            findings.push(
                Finding::warning(
                    kind::LINK_NOT_CANONICAL,
                    format!("{leads} {path}, whose canonical URL is {canonical}"),
                )
                .details(json!({
                    "link": path,
                    "target_page_id": target.page_id,
                    "canonical": canonical,
                })),
            );
        }
    }

    findings
        .into_iter()
        .map(|finding| finding.fingerprint(path))
        .collect()
}

/// A URL as a path of the site if it is one, in full otherwise.
fn site_path(url: &Url, rules: &UrlRules) -> String {
    match rules.classify(url.clone()) {
        Target::Internal(path) => path,
        _ => url.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{ORIGIN, rules};
    use super::*;
    use crate::issues::Severity;

    fn target(status: u16) -> ScannedTarget<'static> {
        ScannedTarget {
            page_id: 7,
            path: "/ziel",
            status: Some(status),
            redirect_to: None,
            canonical: None,
        }
    }

    fn url(path: &str) -> Url {
        Url::parse(ORIGIN).unwrap().join(path).unwrap()
    }

    #[test]
    fn a_fine_target_says_nothing_about_its_source() {
        assert!(findings(SourceKind::Link, &target(200), &rules()).is_empty());
    }

    #[test]
    fn a_broken_target_is_a_broken_link_on_the_source() {
        for status in [404, 410, 400, 500] {
            let found = findings(SourceKind::Link, &target(status), &rules());
            assert_eq!(found.len(), 1, "{status}");
            assert_eq!(found[0].kind, kind::BROKEN_LINK);
            assert_eq!(found[0].severity, Severity::Error);
            assert_eq!(found[0].fingerprint, "/ziel");
            assert_eq!(
                found[0].details,
                json!({ "target": "/ziel", "target_page_id": 7, "status": status })
            );
        }
        let found = findings(SourceKind::Redirect, &target(404), &rules());
        assert_eq!(found[0].message, "Redirects to /ziel, which returns 404");
    }

    #[test]
    fn denied_access_and_failed_requests_are_not_broken_links() {
        assert!(findings(SourceKind::Link, &target(403), &rules()).is_empty());
        let unreachable = ScannedTarget {
            status: None,
            ..target(200)
        };
        assert!(findings(SourceKind::Link, &unreachable, &rules()).is_empty());
    }

    #[test]
    fn a_link_to_a_redirect() {
        let to = url("/ziel/");
        let redirecting = ScannedTarget {
            redirect_to: Some(&to),
            ..target(301)
        };
        let found = findings(SourceKind::Link, &redirecting, &rules());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, kind::LINK_TO_REDIRECT);
        assert_eq!(found[0].severity, Severity::Warning);
        assert_eq!(
            found[0].details,
            json!({ "link": "/ziel", "target_page_id": 7, "status": 301, "redirects_to": "/ziel/" })
        );

        // A page that redirects on is not blamed for the next hop.
        assert!(findings(SourceKind::Redirect, &redirecting, &rules()).is_empty());

        let external = Url::parse("https://elsewhere.example/x").unwrap();
        let leaving = ScannedTarget {
            redirect_to: Some(&external),
            ..target(302)
        };
        let found = findings(SourceKind::Link, &leaving, &rules());
        assert_eq!(
            found[0].details["redirects_to"],
            "https://elsewhere.example/x"
        );
    }

    #[test]
    fn a_link_to_a_non_canonical_url() {
        let other = url("/artikel-1/");
        let page = ScannedTarget {
            canonical: Some(&other),
            ..target(200)
        };
        let found = findings(SourceKind::Link, &page, &rules());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, kind::LINK_NOT_CANONICAL);
        assert_eq!(found[0].details["canonical"], "/artikel-1/");

        // The canonical is the linked URL itself; a fragment is no difference.
        let same = url("/ziel#oben");
        let page = ScannedTarget {
            canonical: Some(&same),
            ..target(200)
        };
        assert!(findings(SourceKind::Link, &page, &rules()).is_empty());

        // A canonical on another site is reported on the page, not on the link.
        let external = Url::parse("https://elsewhere.example/ziel").unwrap();
        let page = ScannedTarget {
            canonical: Some(&external),
            ..target(200)
        };
        assert!(findings(SourceKind::Link, &page, &rules()).is_empty());
    }

    #[test]
    fn ignored_parameters_are_no_difference_to_the_canonical() {
        let settings = crate::site::SiteSettings {
            canonical_ignore_params: vec!["utm_source".into(), "^tw_".into()],
            ..Default::default()
        };
        let rules = UrlRules::new(ORIGIN, &settings).unwrap();
        let canonical = url("/spenden/");
        let page = |path: &'static str| ScannedTarget {
            path,
            canonical: Some(&canonical),
            ..target(200)
        };

        for same in [
            "/spenden/?tw_target=Projekt",
            "/spenden/?utm_source=brief&tw_target=Projekt",
        ] {
            let found = findings(SourceKind::Link, &page(same), &rules);
            assert!(found.is_empty(), "{same}: {found:?}");
        }

        // Another parameter is still a difference, and the link is named as written.
        let found = findings(
            SourceKind::Link,
            &page("/spenden/?tw_target=Projekt&seite=2"),
            &rules,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            found[0].details["link"],
            "/spenden/?tw_target=Projekt&seite=2"
        );
    }

    #[test]
    fn seeds_have_no_source() {
        assert!(findings(SourceKind::Seed, &target(404), &rules()).is_empty());
    }

    #[test]
    fn a_sitemap_entry_is_judged_like_a_link() {
        let found = findings(SourceKind::Sitemap, &target(404), &rules());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, kind::BROKEN_LINK);
        assert_eq!(
            found[0].message,
            "The sitemap lists /ziel, which returns 404"
        );

        let to = url("/ziel/");
        let redirecting = ScannedTarget {
            redirect_to: Some(&to),
            ..target(301)
        };
        let found = findings(SourceKind::Sitemap, &redirecting, &rules());
        assert_eq!(found[0].kind, kind::LINK_TO_REDIRECT);
    }
}
