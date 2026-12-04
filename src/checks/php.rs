//! PHP error output that made it into the page: `display_errors` messages,
//! with or without HTML formatting, and Xdebug's error tables.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::json;

use super::{PageContext, first_match};
use crate::issues::{Finding, kind};

/// `<b>Warning</b>:  message in <b>/path/file.php</b> on line <b>12</b>` and
/// the same without the tags (`html_errors = Off`).
static MESSAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)
        (?:<b>)?
        (?:Fatal\ error|Parse\ error|Warning|Notice|Deprecated|Strict\ Standards)
        (?:</b>)?
        :\s+ [^\n]{1,600}?
        \s+in\s+ (?:<b>)? [^<\n]{1,300}? (?:</b>)?
        \s+on\s+line\s+ (?:<b>)? \d+ (?:</b>)?",
    )
    .expect("valid pattern")
});

static XDEBUG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"class=["']xdebug-error[^>]*>"#).expect("valid pattern"));

pub fn check(page: &PageContext<'_>, out: &mut Vec<Finding>) {
    let Some(body) = page.body() else { return };

    let found = first_match(&MESSAGE, body).or_else(|| first_match(&XDEBUG, body));
    if let Some((matched, count)) = found {
        out.push(
            Finding::error(kind::PHP_ERROR, "Shows a PHP error message")
                .details(json!({ "match": matched, "count": count })),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::CheckSettings;
    use super::super::testing::*;
    use super::*;

    fn found(body: &str) -> Vec<Finding> {
        findings(Ok(html(200, &page(body))), &CheckSettings::default())
    }

    #[test]
    fn html_formatted_messages() {
        let found = found(
            "<br />\n<b>Warning</b>:  Undefined variable $x in <b>/var/www/html/index.php</b> on line <b>12</b><br />\n\
             <br />\n<b>Deprecated</b>:  strlen(): Passing null in <b>/var/www/html/a.php</b> on line <b>3</b><br />",
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, kind::PHP_ERROR);
        assert_eq!(
            found[0].details["match"],
            "<b>Warning</b>: Undefined variable $x in <b>/var/www/html/index.php</b> on line <b>12</b>"
        );
        assert_eq!(found[0].details["count"], 2);
    }

    #[test]
    fn plain_messages() {
        for message in [
            "Fatal error: Uncaught Error: Call to undefined function foo() in /var/www/html/index.php on line 3",
            "Parse error: syntax error, unexpected token \"}\" in /var/www/html/index.php on line 9",
            "Notice: Undefined index: id in /var/www/html/index.php on line 20",
        ] {
            let found = found(message);
            assert_eq!(found.len(), 1, "{message}");
            assert_eq!(found[0].details["match"], message);
        }
    }

    #[test]
    fn xdebug_tables() {
        let found =
            found("<table class='xdebug-error xe-warning' dir='ltr'><tr><th>x</th></tr></table>");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, kind::PHP_ERROR);
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        for text in [
            "<p>Warning: this product contains nuts.</p>",
            "<p>Notice: we are closed on line 5 of the timetable.</p>",
            "<p>Deprecated features are listed in the changelog.</p>",
        ] {
            assert!(found(text).is_empty(), "{text}");
        }
    }
}
