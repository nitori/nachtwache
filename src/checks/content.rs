//! The content of the page: nothing there at all, or one of the site's own
//! error texts.

use reqwest::header::CONTENT_LENGTH;
use scraper::{ElementRef, Html};
use serde_json::json;

use super::{PageContext, first_match};
use crate::crawl::fetch::Fetched;
use crate::html::selector;
use crate::issues::{Finding, kind};
use crate::size;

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

    if let Some(response) = page.response()
        && let Some(limit) = response.cut_off_at
    {
        out.push(too_large(limit, announced_length(response)));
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

/// The HTML went over the size limit. Everything after the limit was neither
/// checked nor searched for links, and HTML of that size is rarely intended.
fn too_large(limit: usize, announced: Option<usize>) -> Finding {
    let mut message = format!(
        "The HTML is larger than {}; the rest was cut off and not checked",
        size::format(limit)
    );
    if let Some(announced) = announced {
        message.push_str(&format!(
            " (the server announces {})",
            size::format(announced)
        ));
    }
    Finding::warning(kind::PAGE_TOO_LARGE, message).details(json!({
        "limit_bytes": limit,
        "content_length": announced,
    }))
}

/// The `Content-Length` of the response. Servers leave it out for chunked
/// answers, and it is gone for compressed ones: the client removes it when
/// it unpacks the body, since it counted the packed bytes.
fn announced_length(response: &Fetched) -> Option<usize> {
    response
        .headers
        .get(CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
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
    fn a_page_that_was_cut_off_is_too_large() {
        let limit = 5 * 1024 * 1024;
        let mut response = html(200, &page("<p>Der Anfang einer sehr langen Seite</p>"));
        response.cut_off_at = Some(limit);

        let found = findings(Ok(response.clone()), &CheckSettings::default());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, kind::PAGE_TOO_LARGE);
        assert_eq!(
            found[0].message,
            "The HTML is larger than 5 MB; the rest was cut off and not checked"
        );
        assert_eq!(found[0].details["limit_bytes"], limit);
        assert!(found[0].details["content_length"].is_null());

        // The size the server announces is named, if it announces one.
        let response = with_header(response, "content-length", "13107200");
        let found = findings(Ok(response), &CheckSettings::default());
        assert_eq!(
            found[0].message,
            "The HTML is larger than 5 MB; the rest was cut off and not checked \
             (the server announces 12.5 MB)"
        );
        assert_eq!(found[0].details["content_length"], 13_107_200);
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
