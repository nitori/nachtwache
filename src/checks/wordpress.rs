//! WordPress: its error pages, in English and German.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::json;

use super::{PageContext, first_match};
use crate::issues::{Finding, kind};

static CRITICAL_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)There has been a critical error on (?:this|your) website|Es gab einen kritischen Fehler auf (?:deiner|Ihrer|dieser) Website",
    )
    .expect("valid pattern")
});

static DB_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)Error establishing a database connection|Fehler beim Aufbau einer Datenbankverbindung|WordPress database error|WordPress-Datenbank-Fehler",
    )
    .expect("valid pattern")
});

static MAINTENANCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)Briefly unavailable for scheduled maintenance|Wartungsarbeiten")
        .expect("valid pattern")
});

pub fn check(page: &PageContext<'_>, out: &mut Vec<Finding>) {
    let Some(body) = page.body() else { return };

    if let Some((matched, _)) = first_match(&CRITICAL_ERROR, body) {
        out.push(
            Finding::error(
                kind::WP_CRITICAL_ERROR,
                "Shows the WordPress critical error page",
            )
            .details(json!({ "match": matched })),
        );
    }
    if let Some((matched, count)) = first_match(&DB_ERROR, body) {
        out.push(
            Finding::error(kind::WP_DB_ERROR, "Shows a WordPress database error")
                .details(json!({ "match": matched, "count": count })),
        );
    }
}

/// While it updates, WordPress answers 503 with "Briefly unavailable for
/// scheduled maintenance. Check back in a minute."
pub fn is_maintenance(status: u16, body: Option<&str>) -> bool {
    status == 503 && body.is_some_and(|body| MAINTENANCE.is_match(body))
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;

    #[test]
    fn the_critical_error_page() {
        for text in [
            "<p>There has been a critical error on this website.</p>",
            "<p>Es gab einen kritischen Fehler auf deiner Website.</p>",
        ] {
            assert_eq!(
                kinds(Ok(html(500, &page(text)))),
                [kind::HTTP_5XX, kind::WP_CRITICAL_ERROR],
                "{text}"
            );
        }
    }

    #[test]
    fn database_errors() {
        assert_eq!(
            kinds(Ok(html(
                500,
                "<title>Database Error</title><h1>Error establishing a database connection</h1>"
            ))),
            [kind::HTTP_5XX, kind::WP_DB_ERROR]
        );
        // Printed into an otherwise working page.
        assert_eq!(
            kinds(Ok(html(
                200,
                &page(
                    "<div id=\"error\"><p class=\"wpdberror\"><strong>WordPress database error:</strong> [Table 'wp_x' doesn't exist]</p></div>"
                )
            ))),
            [kind::WP_DB_ERROR]
        );
    }

    #[test]
    fn the_maintenance_page() {
        let body =
            "<h1>Briefly unavailable for scheduled maintenance. Check back in a minute.</h1>";
        assert!(is_maintenance(503, Some(body)));
        assert!(!is_maintenance(200, Some(body)));
        assert!(!is_maintenance(503, Some("<h1>Service Unavailable</h1>")));
    }
}
