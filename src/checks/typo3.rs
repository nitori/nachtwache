//! TYPO3: the "Oops" of a failed content element or page, exception pages of
//! the debug mode, and `t3://` links that were printed without being resolved.
//! The texts come from the TYPO3 sources; see `docs/plan.md`, section 4.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::json;

use super::{MAX_MATCH_CHARS, PageContext, first_match};
use crate::html::{excerpt, selector};
use crate::issues::{Finding, kind};

/// Most links that are listed in the details of one `typo3_t3_link` issue.
const MAX_LISTED_LINKS: usize = 10;

/// `Oops, an error occurred! Code: …` (v9–v12), `… Request: …` (v13) and the
/// TYPO3 4.x spelling `occured`.
static OOPS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)Oops, an error occurr?ed!?(?:\s*(?:Code|Request):\s*[\w.\-]+)?")
        .expect("valid pattern")
});

/// The `<meta http-equiv="refresh">` of the "Page is being generated" answer.
static META_REFRESH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)<meta[^>]+http-equiv\s*=\s*["']?refresh"#).expect("valid pattern")
});

pub fn check(page: &PageContext<'_>, out: &mut Vec<Finding>) {
    let Some(body) = page.body() else { return };

    if let Some((matched, count)) = first_match(&OOPS, body) {
        out.push(
            Finding::error(kind::TYPO3_OOPS, "Shows \"Oops, an error occurred!\"")
                .details(json!({ "match": matched, "count": count })),
        );
    }

    if body.contains("<title>TYPO3 Exception</title>") || body.contains("Uncaught TYPO3 Exception")
    {
        let message = page
            .document
            .and_then(|document| document.select(selector(".trace-message")).next())
            .map(|element| excerpt(&element.text().collect::<String>(), MAX_MATCH_CHARS));
        out.push(
            Finding::error(kind::TYPO3_EXCEPTION, "Shows a TYPO3 exception page")
                .details(json!({ "match": message })),
        );
    }

    if let Some(document) = page.document {
        let mut count = 0;
        let mut links = BTreeSet::new();
        for element in document.select(selector(r#"[href^="t3://"], [src^="t3://"]"#)) {
            count += 1;
            let link = element
                .value()
                .attr("href")
                .filter(|href| href.starts_with("t3://"))
                .or_else(|| element.value().attr("src"));
            if let Some(link) = link
                && links.len() < MAX_LISTED_LINKS
            {
                links.insert(excerpt(link, MAX_MATCH_CHARS));
            }
        }
        if count > 0 {
            out.push(
                Finding::error(
                    kind::TYPO3_T3_LINK,
                    "Contains t3:// links that were not turned into URLs",
                )
                .details(json!({ "links": links, "count": count })),
            );
        }
    }
}

/// TYPO3 up to 7.6 answers 503 with a meta refresh and "Page is being
/// generated." while another process renders the page. That passes within
/// seconds and says nothing about the health of the server.
pub fn is_being_generated(status: u16, body: Option<&str>) -> bool {
    status == 503
        && body.is_some_and(|body| {
            body.contains("Page is being generated") || META_REFRESH.is_match(body)
        })
}

#[cfg(test)]
mod tests {
    use super::super::CheckSettings;
    use super::super::testing::*;
    use super::*;

    fn one(body: &str) -> Finding {
        let mut found = findings(Ok(html(200, &page(body))), &CheckSettings::default());
        assert_eq!(found.len(), 1, "{found:?}");
        found.remove(0)
    }

    #[test]
    fn oops_in_all_its_spellings() {
        let finding = one("<p>Oops, an error occurred! Code: 20261204091533a1b2c3d4</p>");
        assert_eq!(finding.kind, kind::TYPO3_OOPS);
        assert_eq!(
            finding.details["match"],
            "Oops, an error occurred! Code: 20261204091533a1b2c3d4"
        );
        assert_eq!(finding.details["count"], 1);

        let finding = one(
            "<p>Oops, an error occurred! Request: 8a7b6c5d4e3f</p><p>oops, an error occured!</p>",
        );
        assert_eq!(
            finding.details["match"],
            "Oops, an error occurred! Request: 8a7b6c5d4e3f"
        );
        assert_eq!(finding.details["count"], 2);
    }

    #[test]
    fn the_full_page_oops_is_found_in_the_title() {
        let body = "<html><head><title>Oops, an error occurred!</title></head>\
                    <body><h1>Oops, an error occurred!</h1><p>Mehr dazu im Log.</p></body></html>";
        assert_eq!(
            kinds(Ok(html(500, body))),
            [kind::HTTP_5XX, kind::TYPO3_OOPS]
        );
    }

    #[test]
    fn unresolved_t3_links() {
        let finding = one(
            r#"<a href="t3://page?uid=42">A</a> <a href="t3://page?uid=42">B</a>
               <img src="t3://file?uid=7" alt=""> <a href="/ok/">C</a>"#,
        );
        assert_eq!(finding.kind, kind::TYPO3_T3_LINK);
        assert_eq!(finding.details["count"], 3);
        assert_eq!(
            finding.details["links"],
            json!(["t3://file?uid=7", "t3://page?uid=42"])
        );
    }

    #[test]
    fn the_debug_exception_page() {
        let body = r#"<html><head><title>TYPO3 Exception</title></head><body>
            <div class="exception-page"><h1>Whoops, looks like something went wrong.</h1>
            <p class="trace-message break-long-words">Call to undefined method   Foo::bar()</p>
            </div></body></html>"#;
        let found = findings(Ok(html(500, body)), &CheckSettings::default());
        let exception = found
            .iter()
            .find(|finding| finding.kind == kind::TYPO3_EXCEPTION)
            .expect("exception finding");
        assert_eq!(
            exception.details["match"],
            "Call to undefined method Foo::bar()"
        );
    }

    #[test]
    fn page_is_being_generated() {
        let default_text = "<html><head><meta http-equiv=\"refresh\" content=\"10\" /></head>\
                            <body><strong>Page is being generated.</strong></body></html>";
        assert!(is_being_generated(503, Some(default_text)));
        // The text can be changed; the refresh stays.
        assert!(is_being_generated(
            503,
            Some("<META HTTP-EQUIV='Refresh' content='10'>Moment bitte")
        ));
        assert!(!is_being_generated(
            503,
            Some("<h1>Service Unavailable</h1>")
        ));
        assert!(!is_being_generated(200, Some(default_text)));
        assert!(!is_being_generated(503, None));
    }
}
