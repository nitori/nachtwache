//! The content of the page: nothing there at all, or one of the site's own
//! error texts.

use scraper::{ElementRef, Html};
use serde_json::json;

use super::{PageContext, first_match};
use crate::html::selector;
use crate::issues::{Finding, kind};

/// Elements that show something without containing text.
const MEDIA: &str = "img, picture, svg, video, audio, iframe, object, embed, canvas, input, button";

pub fn check(page: &PageContext<'_>, out: &mut Vec<Finding>) {
    if page.is_success()
        && let Some(document) = page.document
        && is_empty(document)
    {
        out.push(Finding::warning(
            kind::EMPTY_PAGE,
            "Is delivered without any visible content",
        ));
    }

    if let Some(body) = page.body() {
        for pattern in &page.settings.error_patterns {
            if let Some((matched, count)) = first_match(pattern, body) {
                out.push(
                    Finding::error(
                        kind::CUSTOM_PATTERN,
                        format!("Matches the error pattern `{}`", pattern.as_str()),
                    )
                    .fingerprint(pattern.as_str())
                    .details(json!({
                        "pattern": pattern.as_str(),
                        "match": matched,
                        "count": count,
                    })),
                );
            }
        }
    }
}

/// No text and no media in the body.
fn is_empty(document: &Html) -> bool {
    let Some(body) = document.select(selector("body")).next() else {
        return true;
    };
    if body.select(selector(MEDIA)).next().is_some() {
        return false;
    }
    !body.descendants().any(|node| {
        let Some(text) = node.value().as_text() else {
            return false;
        };
        let hidden = node
            .parent()
            .and_then(ElementRef::wrap)
            .is_some_and(|parent| matches!(parent.value().name(), "script" | "style" | "template"));
        !hidden && !text.trim().is_empty()
    })
}

#[cfg(test)]
mod tests {
    use regex::Regex;

    use super::super::CheckSettings;
    use super::super::testing::*;
    use super::*;

    #[test]
    fn pages_without_visible_content_are_empty() {
        for body in [
            "",
            "   \n",
            "<html><head><title>Seite</title></head><body>  </body></html>",
            "<html><body><script>var a = 1;</script><style>p { color: red }</style></body></html>",
        ] {
            assert_eq!(kinds(Ok(html(200, body))), [kind::EMPTY_PAGE], "{body:?}");
        }
    }

    #[test]
    fn text_or_media_is_content() {
        for body in [
            "<html><body><p>Hallo</p></body></html>",
            "<html><body><img src=\"/a.jpg\" alt=\"\"></body></html>",
            "<html><body><div><svg></svg></div></body></html>",
            "nur Text",
        ] {
            assert!(kinds(Ok(html(200, body))).is_empty(), "{body:?}");
        }
    }

    #[test]
    fn empty_error_pages_and_files_are_not_reported_as_empty() {
        assert_eq!(kinds(Ok(html(404, ""))), [kind::NOT_FOUND]);
        assert_eq!(
            kinds(Ok(plain(200, Some("application/pdf")))),
            [kind::NOT_HTML]
        );
    }

    #[test]
    fn the_sites_own_error_patterns() {
        let settings = CheckSettings {
            error_patterns: vec![
                Regex::new("Es ist ein Fehler aufgetreten").unwrap(),
                Regex::new(r"Fehlercode \d+").unwrap(),
                Regex::new("kommt nicht vor").unwrap(),
            ],
            ..CheckSettings::default()
        };
        let body = page("<p>Es ist ein Fehler aufgetreten. Fehlercode 17, Fehlercode 18</p>");
        let found = findings(Ok(html(200, &body)), &settings);

        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().all(|f| f.kind == kind::CUSTOM_PATTERN));
        assert_eq!(found[0].fingerprint, "Es ist ein Fehler aufgetreten");
        assert_eq!(found[1].fingerprint, r"Fehlercode \d+");
        assert_eq!(found[1].details["match"], "Fehlercode 17");
        assert_eq!(found[1].details["count"], 2);
    }
}
