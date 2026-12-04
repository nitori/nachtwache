//! Whether search engines may index the page, and where its canonical points.

use serde_json::json;
use url::Url;

use super::PageContext;
use crate::crawl::links::Target;
use crate::html::selector;
use crate::issues::{Finding, kind};

/// The robots directives of a page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Robots {
    /// Content of `<meta name="robots">`.
    pub meta: Option<String>,
    /// Value of the `X-Robots-Tag` header.
    pub header: Option<String>,
}

impl Robots {
    pub fn noindex(&self) -> bool {
        [&self.meta, &self.header]
            .into_iter()
            .flatten()
            .any(|directives| says_noindex(directives))
    }
}

/// `noindex` or `none` among comma-separated directives. The header may put a
/// crawler name in front (`googlebot: noindex`).
fn says_noindex(directives: &str) -> bool {
    directives.split(',').any(|directive| {
        let directive = directive.rsplit(':').next().unwrap_or(directive).trim();
        directive.eq_ignore_ascii_case("noindex") || directive.eq_ignore_ascii_case("none")
    })
}

pub fn robots(page: &PageContext<'_>) -> Robots {
    let meta: Vec<&str> = page
        .document
        .into_iter()
        .flat_map(|document| document.select(selector("meta[name][content]")))
        .filter(|meta| {
            meta.value()
                .attr("name")
                .is_some_and(|name| name.trim().eq_ignore_ascii_case("robots"))
        })
        .filter_map(|meta| meta.value().attr("content"))
        .collect();

    let header: Vec<&str> = page
        .response()
        .into_iter()
        .flat_map(|response| response.headers.get_all("x-robots-tag"))
        .filter_map(|value| value.to_str().ok())
        .collect();

    Robots {
        meta: (!meta.is_empty()).then(|| meta.join(", ")),
        header: (!header.is_empty()).then(|| header.join(", ")),
    }
}

/// Whether the page may be indexed. `None` for everything that is not a
/// successfully delivered HTML page.
pub fn indexable(page: &PageContext<'_>) -> Option<bool> {
    (page.is_success() && page.document.is_some()).then(|| !robots(page).noindex())
}

/// The canonical URL a successfully delivered HTML page names.
pub fn canonical(page: &PageContext<'_>) -> Option<Url> {
    if !page.is_success() {
        return None;
    }
    page.document?
        .select(selector("link[rel][href]"))
        .find(|link| {
            link.value().attr("rel").is_some_and(|rel| {
                rel.split_ascii_whitespace()
                    .any(|token| token.eq_ignore_ascii_case("canonical"))
            })
        })
        .and_then(|link| link.value().attr("href"))
        .and_then(|href| page.url.join(href.trim()).ok())
}

pub fn check(page: &PageContext<'_>, out: &mut Vec<Finding>) {
    if !page.is_success() {
        return;
    }

    let robots = robots(page);
    if robots.noindex() {
        if !page.settings.expect_noindex {
            out.push(
                Finding::warning(kind::NOINDEX, "Is excluded from search engines (noindex)")
                    .details(json!({
                        "meta_robots": robots.meta,
                        "x_robots_tag": robots.header,
                    })),
            );
        }
    } else if page.settings.expect_noindex && page.document.is_some() {
        out.push(Finding::warning(
            kind::INDEXABLE,
            "Can be indexed, although the site is meant to be noindex",
        ));
    }

    if let Some(canonical) = canonical(page)
        && page.rules.classify(canonical.clone()) == Target::External
    {
        out.push(
            Finding::warning(
                kind::CANONICAL_EXTERNAL,
                format!("The canonical URL points to another site: {canonical}"),
            )
            .details(json!({ "canonical": canonical.as_str() })),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::CheckSettings;
    use super::super::testing::*;
    use super::*;

    fn head(tags: &str) -> String {
        format!(
            "<!doctype html><html><head><title>Seite</title>{tags}</head>\
             <body><h1>Seite</h1></body></html>"
        )
    }

    fn staging() -> CheckSettings {
        CheckSettings {
            expect_noindex: true,
            ..CheckSettings::default()
        }
    }

    #[test]
    fn noindex_directives_are_recognized() {
        for directives in [
            "noindex",
            "NOINDEX, follow",
            "index,noindex",
            "none",
            "googlebot: noindex",
        ] {
            assert!(says_noindex(directives), "{directives}");
        }
        for directives in [
            "index, follow",
            "nofollow",
            "",
            "unavailable_after: 25 Jun 2030 15:00:00 PST",
        ] {
            assert!(!says_noindex(directives), "{directives}");
        }
    }

    #[test]
    fn noindex_in_the_meta_tag_is_reported() {
        let body = head(r#"<meta name="ROBOTS" content="noindex,follow">"#);
        let found = findings(Ok(html(200, &body)), &CheckSettings::default());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, kind::NOINDEX);
        assert_eq!(found[0].details["meta_robots"], "noindex,follow");
        assert!(found[0].details["x_robots_tag"].is_null());
    }

    #[test]
    fn noindex_in_the_header_is_reported_for_files_too() {
        let response = with_header(
            plain(200, Some("application/pdf")),
            "x-robots-tag",
            "noindex",
        );
        assert_eq!(kinds(Ok(response)), [kind::NOINDEX, kind::NOT_HTML]);
    }

    #[test]
    fn error_pages_and_redirects_are_not_judged() {
        let body = head(r#"<meta name="robots" content="noindex">"#);
        assert_eq!(kinds(Ok(html(404, &body))), [kind::NOT_FOUND]);
        with_page(Ok(html(404, &body)), &CheckSettings::default(), |page| {
            assert_eq!(indexable(page), None);
        });
    }

    #[test]
    fn a_staging_site_expects_noindex() {
        let noindex = head(r#"<meta name="robots" content="noindex">"#);
        assert!(findings(Ok(html(200, &noindex)), &staging()).is_empty());

        let found = findings(Ok(html(200, &head(""))), &staging());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, kind::INDEXABLE);

        // Files without a noindex header are not reported one by one.
        let found = findings(Ok(plain(200, Some("application/pdf"))), &staging());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, kind::NOT_HTML);
    }

    #[test]
    fn indexable_is_known_for_html_pages_only() {
        let settings = CheckSettings::default();
        with_page(Ok(html(200, &head(""))), &settings, |page| {
            assert_eq!(indexable(page), Some(true));
        });
        let noindex = head(r#"<meta name="robots" content="none">"#);
        with_page(Ok(html(200, &noindex)), &settings, |page| {
            assert_eq!(indexable(page), Some(false));
        });
        with_page(Ok(plain(200, Some("application/pdf"))), &settings, |page| {
            assert_eq!(indexable(page), None);
        });
    }

    #[test]
    fn the_canonical_is_resolved_and_an_external_one_reported() {
        let settings = CheckSettings::default();
        let own = head(r#"<link rel="canonical" href="/seite/">"#);
        with_page(Ok(html(200, &own)), &settings, |page| {
            assert_eq!(
                canonical(page).unwrap().as_str(),
                format!("{ORIGIN}/seite/")
            );
        });
        assert!(kinds(Ok(html(200, &own))).is_empty());

        let leaked = head(r#"<link rel="Canonical" href="https://staging.example.org/seite/">"#);
        let found = findings(Ok(html(200, &leaked)), &settings);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, kind::CANONICAL_EXTERNAL);
        assert_eq!(
            found[0].details["canonical"],
            "https://staging.example.org/seite/"
        );
    }
}
