//! What the answer itself says: error statuses, failed requests, redirects
//! and targets that are not HTML.

use serde_json::json;

use super::PageContext;
use crate::crawl::fetch::FetchError;
use crate::crawl::links::Target;
use crate::issues::{Finding, kind};

pub fn check(page: &PageContext<'_>, out: &mut Vec<Finding>) {
    let response = match page.fetched {
        Ok(response) => response,
        Err(error) => {
            out.push(
                Finding::error(kind::FETCH_FAILED, describe(*error)).details(json!({
                    "error": error.as_str(),
                    "attempts": page.attempts,
                })),
            );
            return;
        }
    };
    let status = response.status;

    match status {
        404 | 410 => out.push(
            Finding::error(kind::NOT_FOUND, format!("Returns {status}"))
                .details(json!({ "status": status })),
        ),
        // Protected areas are often intended; still worth a look.
        401 | 403 => out.push(
            Finding::warning(kind::HTTP_4XX, format!("Returns {status} (access denied)"))
                .details(json!({ "status": status })),
        ),
        400..=499 => out.push(
            Finding::error(kind::HTTP_4XX, format!("Returns {status}"))
                .details(json!({ "status": status })),
        ),
        500..=599 => out.push(
            Finding::error(kind::HTTP_5XX, format!("Returns {status}"))
                .details(json!({ "status": status, "attempts": page.attempts })),
        ),
        _ => {}
    }

    if let Some(target) = page.redirect_target() {
        let details = json!({ "status": status, "target": target.as_str() });
        let finding = match page.rules.classify(target.clone()) {
            Target::External => Finding::info(
                kind::REDIRECT_EXTERNAL,
                format!("Redirects to another site: {target}"),
            ),
            _ => Finding::info(kind::REDIRECT, format!("Redirects to {target}")),
        };
        out.push(finding.details(details));
    }

    if page.is_success() && !response.is_html() {
        out.push(
            Finding::info(kind::NOT_HTML, "Is not an HTML page")
                .details(json!({ "content_type": response.content_type })),
        );
    }
}

fn describe(error: FetchError) -> &'static str {
    match error {
        FetchError::Dns => "The host name does not resolve",
        FetchError::Connect => "No connection to the server",
        FetchError::Timeout => "The request timed out",
        FetchError::Body => "The connection broke while the page was read",
        FetchError::Other => "The request failed",
    }
}

#[cfg(test)]
mod tests {
    use super::super::CheckSettings;
    use super::super::testing::*;
    use super::*;
    use crate::issues::Severity;

    fn one(fetched: Result<crate::crawl::fetch::Fetched, FetchError>) -> Finding {
        let mut findings = findings(fetched, &CheckSettings::default());
        assert_eq!(findings.len(), 1, "{findings:?}");
        findings.remove(0)
    }

    #[test]
    fn missing_pages() {
        for status in [404, 410] {
            let finding = one(Ok(plain(status, None)));
            assert_eq!(finding.kind, kind::NOT_FOUND);
            assert_eq!(finding.severity, Severity::Error);
            assert_eq!(finding.details["status"], status);
        }
    }

    #[test]
    fn other_client_errors_and_denied_access() {
        assert_eq!(one(Ok(plain(400, None))).severity, Severity::Error);
        for status in [401, 403] {
            let finding = one(Ok(plain(status, None)));
            assert_eq!(finding.kind, kind::HTTP_4XX);
            assert_eq!(finding.severity, Severity::Warning);
        }
    }

    #[test]
    fn server_errors_and_failed_requests() {
        let finding = one(Ok(plain(502, None)));
        assert_eq!(finding.kind, kind::HTTP_5XX);
        assert_eq!(finding.details["attempts"], 1);

        let finding = one(Err(FetchError::Timeout));
        assert_eq!(finding.kind, kind::FETCH_FAILED);
        assert_eq!(finding.details["error"], "timeout");
    }

    #[test]
    fn redirects_are_info_and_name_the_target() {
        let finding = one(Ok(with_header(plain(301, None), "location", "/neu/")));
        assert_eq!(finding.kind, kind::REDIRECT);
        assert_eq!(finding.severity, Severity::Info);
        assert_eq!(finding.details["target"], format!("{ORIGIN}/neu/"));

        let finding = one(Ok(with_header(
            plain(302, None),
            "location",
            "https://elsewhere.example/x",
        )));
        assert_eq!(finding.kind, kind::REDIRECT_EXTERNAL);

        // A 3xx without a target says nothing.
        assert!(kinds(Ok(plain(304, None))).is_empty());
    }

    #[test]
    fn files_are_marked_as_not_html() {
        let finding = one(Ok(plain(200, Some("application/pdf"))));
        assert_eq!(finding.kind, kind::NOT_HTML);
        assert_eq!(finding.details["content_type"], "application/pdf");
    }
}
