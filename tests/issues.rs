//! Issues from end to end: what the checkers find on a crawled site becomes
//! issues that open and resolve by themselves, show as tags and counters, and
//! can be silenced with ignore rules.

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::crawl::Crawl;
use common::fixture_site::Reply;
use nachtwache::config::Config;
use nachtwache::crawl::fetch::Fetcher;
use serde_json::{Value, json};

const NOINDEX: &str = r#"<meta name="robots" content="noindex,follow">"#;

/// The issues of a list as `path kind` lines, sorted. Site-level issues have no path.
fn summary(issues: &[Value]) -> Vec<String> {
    let mut lines: Vec<String> = issues
        .iter()
        .map(|issue| {
            format!(
                "{} {}",
                issue["page"]["path"].as_str().unwrap_or("-"),
                issue["kind"].as_str().unwrap()
            )
        })
        .collect();
    lines.sort();
    lines
}

/// The one issue of this kind on the site.
async fn the_issue(crawl: &Crawl, kind: &str) -> Value {
    let mut issues = crawl
        .items(&format!(
            "/issues?kind={kind}&severity=error&severity=warning&severity=info"
        ))
        .await;
    assert_eq!(issues.len(), 1, "{kind}: {issues:?}");
    issues.remove(0)
}

// --- opening and resolving -------------------------------------------------

#[tokio::test]
async fn a_clean_site_has_no_issues() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/"]);
    crawl.web.page("/a/", "A", &[]);
    crawl.run().await;

    assert!(
        crawl
            .items("/issues?ignored=all&state=all")
            .await
            .is_empty()
    );
    assert_eq!(crawl.tags("/").await, ["ok"]);
    let site = crawl.site().await;
    assert_eq!(site["issues"]["errors"], 0);
    assert_eq!(site["issues"]["warnings"], 0);
    assert_eq!(crawl.page("/a/").await["indexable"], true);
}

#[tokio::test]
async fn an_issue_opens_stays_and_resolves_with_the_page() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/"]);
    crawl.web.html("/a/", "A", NOINDEX, "");
    crawl.run().await;

    let issue = the_issue(&crawl, "noindex").await;
    assert_eq!(issue["severity"], "warning");
    assert_eq!(issue["site_id"], crawl.site_id);
    assert_eq!(issue["page"]["path"], "/a/");
    assert_eq!(issue["page"]["url"], format!("{}/a/", crawl.web.origin));
    assert_eq!(
        issue["details"],
        json!({ "meta_robots": "noindex,follow", "x_robots_tag": null })
    );
    assert!(issue["resolved_at"].is_null());
    assert_eq!(issue["ignored"], false);
    assert!(issue["ignore_rule_id"].is_null());

    let page = crawl.page("/a/").await;
    assert_eq!(page["tags"], json!(["noindex"]));
    assert_eq!(page["open_warnings"], 1);
    assert_eq!(page["indexable"], false);
    assert_eq!(crawl.site().await["issues"]["warnings"], 1);
    assert_eq!(crawl.site().await["issues"]["pages_with_issues"], 1);

    // Still there the next day: the same issue, not a second one.
    crawl.rerun().await;
    let again = the_issue(&crawl, "noindex").await;
    assert_eq!(again["id"], issue["id"]);
    assert_eq!(again["first_seen_at"], issue["first_seen_at"]);

    // Fixed: the issue resolves by itself.
    crawl.web.page("/a/", "A", &[]);
    crawl.rerun().await;
    assert!(crawl.items("/issues").await.is_empty());
    let resolved = crawl.items("/issues?state=resolved").await;
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0]["id"], issue["id"]);
    assert!(resolved[0]["resolved_at"].is_string());
    assert_eq!(crawl.tags("/a/").await, ["ok"]);
    assert_eq!(crawl.page("/a/").await["open_warnings"], 0);

    // Broken again: a new issue.
    crawl.web.html("/a/", "A", NOINDEX, "");
    crawl.rerun().await;
    assert_ne!(the_issue(&crawl, "noindex").await["id"], issue["id"]);
    assert_eq!(crawl.items("/issues?state=all").await.len(), 2);
}

#[tokio::test]
async fn error_output_in_pages_is_found() {
    let crawl =
        Crawl::with_settings(json!({ "error_patterns": ["Es ist ein Fehler aufgetreten"] })).await;
    crawl.web.page(
        "/",
        "Start",
        &["/oops/", "/t3/", "/php/", "/wp/", "/eigen/", "/leer/"],
    );
    crawl.web.html(
        "/oops/",
        "Oops",
        "",
        "<p>Oops, an error occurred! Code: 2026120409153312345678</p>",
    );
    crawl
        .web
        .html("/t3/", "T3", "", r#"<a href="t3://page?uid=42">Mehr</a>"#);
    crawl.web.html(
        "/php/",
        "PHP",
        "",
        "<br />\n<b>Warning</b>:  Undefined variable $x in <b>/var/www/index.php</b> on line <b>12</b><br />",
    );
    crawl.web.html(
        "/wp/",
        "WP",
        "",
        "<p>There has been a critical error on this website.</p>",
    );
    crawl.web.html(
        "/eigen/",
        "Eigen",
        "",
        "<p>Es ist ein Fehler aufgetreten.</p>",
    );
    crawl.web.set("/leer/", Reply::file("text/html", ""));
    crawl.run().await;

    assert_eq!(
        summary(&crawl.items("/issues").await),
        [
            "/eigen/ custom_pattern",
            "/leer/ empty_page",
            "/oops/ typo3_oops",
            "/php/ php_error",
            "/t3/ typo3_t3_link",
            "/wp/ wp_critical_error",
        ]
    );
    assert_eq!(
        the_issue(&crawl, "typo3_oops").await["details"],
        json!({ "match": "Oops, an error occurred! Code: 2026120409153312345678", "count": 1 })
    );
    assert_eq!(crawl.site().await["issues"]["errors"], 5);
    assert_eq!(crawl.site().await["issues"]["warnings"], 1);
}

#[tokio::test]
async fn a_server_error_becomes_an_issue_after_the_retries() {
    let crawl = Crawl::new().await;
    crawl.web.set("/", Reply::status(500));

    for _ in 0..3 {
        crawl.rerun().await;
        assert!(crawl.items("/issues").await.is_empty(), "still retrying");
    }
    crawl.rerun().await;

    let issue = the_issue(&crawl, "http_5xx").await;
    assert_eq!(issue["details"], json!({ "status": 500, "attempts": 4 }));
    assert_eq!(crawl.tags("/").await, ["http_5xx"]);

    // While it is retried the next day, the issue stays open.
    crawl.rerun().await;
    assert_eq!(the_issue(&crawl, "http_5xx").await["id"], issue["id"]);

    crawl.web.page("/", "Start", &[]);
    crawl.rerun().await;
    assert!(crawl.items("/issues").await.is_empty());
}

#[tokio::test]
async fn a_staging_site_reports_indexable_pages_instead_of_noindex() {
    let crawl = Crawl::with_site(json!({ "expect_noindex": true })).await;
    crawl
        .web
        .html("/", "Start", NOINDEX, r#"<a href="/offen/">Offen</a>"#);
    crawl.web.page("/offen/", "Offen", &[]);
    crawl.run().await;

    assert_eq!(
        summary(&crawl.items("/issues").await),
        ["/offen/ indexable"]
    );
}

#[tokio::test]
async fn disabled_checks_are_not_reported() {
    let crawl =
        Crawl::with_settings(json!({ "disabled_checks": ["noindex", "broken_link"] })).await;
    crawl
        .web
        .html("/", "Start", NOINDEX, r#"<a href="/weg/">Weg</a>"#);
    crawl.run().await;

    assert_eq!(summary(&crawl.items("/issues").await), ["/weg/ not_found"]);

    let (status, body) = crawl
        .app
        .patch(
            &crawl.url(""),
            json!({ "settings": { "disabled_checks": ["tippfehler"] } }),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["fields"]["settings.disabled_checks"].is_string());
}

// --- issues about links -----------------------------------------------------

#[tokio::test]
async fn a_broken_link_is_reported_on_the_page_with_the_link() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/"]);
    crawl.web.page("/a/", "A", &["/weg/", "/auch-weg/"]);
    crawl.run().await;

    assert_eq!(
        summary(&crawl.items("/issues").await),
        [
            "/a/ broken_link",
            "/a/ broken_link",
            "/auch-weg/ not_found",
            "/weg/ not_found",
        ]
    );
    assert_eq!(crawl.tags("/a/").await, ["broken_link"]);
    assert_eq!(crawl.page("/a/").await["open_errors"], 2);
    assert_eq!(
        crawl.page("/a/").await["tag_counts"],
        json!({ "broken_link": 2 })
    );

    let a_id = crawl.page("/a/").await["id"].as_i64().unwrap();
    let weg_id = crawl.page("/weg/").await["id"].as_i64().unwrap();
    let on_a = crawl
        .items(&format!("/issues?page_id={a_id}&sort=-last_seen_at"))
        .await;
    assert_eq!(on_a.len(), 2);
    let broken = on_a
        .iter()
        .find(|issue| issue["details"]["target"] == "/weg/")
        .expect("issue about /weg/");
    assert_eq!(broken["message"], "Links to /weg/, which returns 404");
    assert_eq!(
        broken["details"],
        json!({ "target": "/weg/", "target_page_id": weg_id, "status": 404 })
    );

    // One target comes back: its two issues resolve, the others stay.
    crawl.web.page("/weg/", "Wieder da", &[]);
    crawl.rerun().await;
    assert_eq!(
        summary(&crawl.items("/issues").await),
        ["/a/ broken_link", "/auch-weg/ not_found"]
    );
    assert_eq!(crawl.page("/a/").await["open_errors"], 1);

    // The other link is removed: its target is scrapped, and the issue with it.
    crawl.web.page("/a/", "A", &["/weg/"]);
    crawl.rerun().await;
    assert!(
        crawl
            .items("/issues?state=all")
            .await
            .iter()
            .all(|issue| { issue["resolved_at"].is_string() })
    );
    assert_eq!(crawl.tags("/a/").await, ["ok"]);
    assert_eq!(crawl.page("/a/").await["open_errors"], 0);
    assert_eq!(crawl.site().await["issues"]["errors"], 0);
}

#[tokio::test]
async fn a_link_to_a_redirect_is_a_warning_on_the_page_with_the_link() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/produkte"]);
    crawl
        .web
        .set("/produkte", Reply::redirect(301, "/produkte/"));
    crawl.web.page("/produkte/", "Produkte", &[]);
    crawl.run().await;

    assert_eq!(
        summary(&crawl.items("/issues").await),
        ["/ link_to_redirect"]
    );
    let issue = the_issue(&crawl, "link_to_redirect").await;
    assert_eq!(issue["severity"], "warning");
    assert_eq!(issue["details"]["link"], "/produkte");
    assert_eq!(issue["details"]["status"], 301);
    assert_eq!(issue["details"]["redirects_to"], "/produkte/");

    // The redirect itself is info: a tag next to `ok`, not a problem.
    assert_eq!(crawl.tags("/produkte").await, ["ok", "redirect"]);
    assert_eq!(the_issue(&crawl, "redirect").await["severity"], "info");

    // The link is corrected.
    crawl.web.page("/", "Start", &["/produkte/"]);
    crawl.rerun().await;
    assert!(crawl.items("/issues").await.is_empty());
    assert_eq!(crawl.paths().await, ["/", "/produkte/"]);
}

#[tokio::test]
async fn a_link_to_a_non_canonical_url_is_a_warning_on_the_page_with_the_link() {
    let crawl = Crawl::new().await;
    crawl
        .web
        .page("/", "Start", &["/kategorie/a/artikel-1/", "/artikel-2/"]);
    crawl.web.html(
        "/kategorie/a/artikel-1/",
        "Artikel 1",
        r#"<link rel="canonical" href="/artikel-1/">"#,
        "",
    );
    // A canonical that names the page itself is fine.
    let own = format!(
        r#"<link rel="canonical" href="{}/artikel-2/">"#,
        crawl.web.origin
    );
    crawl.web.html("/artikel-2/", "Artikel 2", &own, "");
    // A canonical on another site is a matter of the page, not of the link.
    crawl.run().await;

    assert_eq!(
        summary(&crawl.items("/issues").await),
        ["/ link_not_canonical"]
    );
    let issue = the_issue(&crawl, "link_not_canonical").await;
    assert_eq!(issue["details"]["link"], "/kategorie/a/artikel-1/");
    assert_eq!(issue["details"]["canonical"], "/artikel-1/");
}

#[tokio::test]
async fn pinning_a_page_takes_the_issue_off_the_page_that_linked_to_it() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/weg/"]);
    crawl.run().await;
    assert_eq!(crawl.tags("/").await, ["broken_link"]);

    crawl
        .app
        .patch(&crawl.url(""), json!({ "always_scan": ["/", "/weg/"] }))
        .await;
    crawl.rerun().await;

    assert_eq!(summary(&crawl.items("/issues").await), ["/weg/ not_found"]);
    assert_eq!(crawl.tags("/").await, ["ok"]);
}

// --- lists -------------------------------------------------------------------

#[tokio::test]
async fn issue_list_filters_and_sorting() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/weg/", "/alt", "/still/"]);
    crawl
        .web
        .set("/alt", Reply::redirect(302, "https://elsewhere.example/"));
    crawl.web.html("/still/", "Still", NOINDEX, "");
    crawl.run().await;

    // Default: open errors and warnings, no info.
    assert_eq!(
        summary(&crawl.items("/issues").await),
        [
            "/ broken_link",
            "/ link_to_redirect",
            "/still/ noindex",
            "/weg/ not_found",
        ]
    );
    assert_eq!(
        summary(&crawl.items("/issues?severity=info").await),
        ["/alt redirect_external"]
    );
    assert_eq!(crawl.items("/issues?severity=error").await.len(), 2);
    assert_eq!(
        crawl
            .items("/issues?severity=error&severity=info")
            .await
            .len(),
        3
    );
    assert_eq!(
        summary(&crawl.items("/issues?kind=noindex").await),
        ["/still/ noindex"]
    );
    assert_eq!(crawl.items("/issues?scope=page").await.len(), 4);
    assert!(crawl.items("/issues?scope=site").await.is_empty());
    assert!(crawl.items("/issues?state=resolved").await.is_empty());
    assert!(
        crawl
            .items("/issues?since=2999-01-01T00:00:00Z")
            .await
            .is_empty()
    );
    assert_eq!(
        crawl
            .items("/issues?since=2020-01-01T00:00:00Z")
            .await
            .len(),
        4
    );

    let by_severity = crawl.items("/issues?sort=severity").await;
    let severities: Vec<&str> = by_severity
        .iter()
        .map(|issue| issue["severity"].as_str().unwrap())
        .collect();
    assert_eq!(severities, ["error", "error", "warning", "warning"]);

    // The envelope, as for every list.
    let (status, list) = crawl.app.get(&crawl.url("/issues?limit=3&kind=x")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["total"], 0);
    let (_, list) = crawl.app.get(&crawl.url("/issues?limit=3")).await;
    assert_eq!(list["total"], 4);
    assert_eq!(list["items"].as_array().unwrap().len(), 3);
    assert_eq!(
        list["links"]["next"],
        format!("/api/v1/sites/{}/issues?limit=3&offset=3", crawl.site_id)
    );

    for query in [
        "state=x",
        "severity=fatal",
        "ignored=maybe",
        "scope=x",
        "sort=x",
        "since=gestern",
        "page_id=x",
    ] {
        let (status, body) = crawl.app.get(&crawl.url(&format!("/issues?{query}"))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}: {body}");
    }
    let (status, _) = crawl.app.get("/api/v1/sites/99999/issues").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_issue_list_across_sites() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/weg/"]);
    crawl.run().await;
    let other = crawl.app.create_site("https://other.example").await;

    let (status, all) = crawl.app.get("/api/v1/issues").await;
    assert_eq!(status, StatusCode::OK, "{all}");
    assert_eq!(all["total"], 2);

    let (_, own) = crawl
        .app
        .get(&format!("/api/v1/issues?site_id={}", crawl.site_id))
        .await;
    assert_eq!(own["total"], 2);
    let (_, none) = crawl
        .app
        .get(&format!("/api/v1/issues?site_id={other}"))
        .await;
    assert_eq!(none["total"], 0);
}

#[tokio::test]
async fn tags_count_the_pages_that_carry_them() {
    let crawl = Crawl::new().await;
    crawl
        .web
        .page("/", "Start", &["/weg/", "/auch-weg/", "/alt", "/still/"]);
    crawl.web.set("/alt", Reply::redirect(301, "/"));
    crawl.web.html("/still/", "Still", NOINDEX, "");
    crawl.run().await;

    let (status, tags) = crawl.app.get(&crawl.url("/tags")).await;
    assert_eq!(status, StatusCode::OK, "{tags}");
    assert_eq!(
        tags["items"],
        json!([
            { "tag": "ok", "severity": null, "pages": 1 },
            { "tag": "broken_link", "severity": "error", "pages": 1 },
            { "tag": "not_found", "severity": "error", "pages": 2 },
            { "tag": "link_to_redirect", "severity": "warning", "pages": 1 },
            { "tag": "noindex", "severity": "warning", "pages": 1 },
            { "tag": "redirect", "severity": "info", "pages": 1 },
        ])
    );
    assert_eq!(tags["total"], 6);
    assert!(tags["links"]["next"].is_null());

    // Each tag leads to its pages.
    assert_eq!(
        crawl.list_paths("tag=not_found").await,
        ["/auch-weg/", "/weg/"]
    );
    assert_eq!(crawl.list_paths("tag=ok").await, ["/alt"]);

    let (_, second) = crawl.app.get(&crawl.url("/tags?limit=2&offset=2")).await;
    assert_eq!(second["items"].as_array().unwrap().len(), 2);
    assert_eq!(second["items"][0]["tag"], "not_found");
    assert!(second["links"]["prev"].is_string());
}

// --- ignore rules ------------------------------------------------------------

#[tokio::test]
async fn ignoring_an_issue_silences_it_without_hiding_it() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/impressum/"]);
    crawl.web.html("/impressum/", "Impressum", NOINDEX, "");
    crawl.run().await;
    let issue = the_issue(&crawl, "noindex").await;

    let (status, rule) = crawl
        .app
        .post(
            &crawl.url(&format!("/issues/{}/ignore", issue["id"])),
            json!({ "note": "soll so sein" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{rule}");
    assert_eq!(rule["kind"], "noindex");
    assert_eq!(rule["path"], "/impressum/");
    assert!(rule["path_pattern"].is_null());
    assert!(rule["fingerprint"].is_null());
    assert_eq!(rule["note"], "soll so sein");
    assert_eq!(rule["matching_issues"], 1);

    // At once, without a scan: no tag, no count, not in the default list.
    assert!(crawl.items("/issues").await.is_empty());
    let page = crawl.page("/impressum/").await;
    assert_eq!(page["tags"], json!(["ok"]));
    assert_eq!(page["open_warnings"], 0);
    assert_eq!(crawl.site().await["issues"]["warnings"], 0);
    assert!(crawl.list_paths("has_issues=true").await.is_empty());

    // But still on record.
    let ignored = crawl.items("/issues?ignored=true").await;
    assert_eq!(ignored.len(), 1);
    assert_eq!(ignored[0]["id"], issue["id"]);
    assert_eq!(ignored[0]["ignored"], true);
    assert_eq!(ignored[0]["ignore_rule_id"], rule["id"]);
    assert_eq!(crawl.items("/issues?ignored=all").await.len(), 1);
    let (_, detail) = crawl
        .app
        .get(&crawl.url(&format!("/pages/{}", page["id"])))
        .await;
    assert_eq!(detail["ignored_issues"], 1);

    // It stays ignored through the next scans.
    crawl.rerun().await;
    assert!(crawl.items("/issues").await.is_empty());
    assert_eq!(crawl.items("/issues?ignored=true").await.len(), 1);

    // Deleting the rule brings the issue back at once.
    let (status, _) = crawl
        .app
        .delete(&crawl.url(&format!("/ignore-rules/{}", rule["id"])))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        summary(&crawl.items("/issues").await),
        ["/impressum/ noindex"]
    );
    assert_eq!(crawl.tags("/impressum/").await, ["noindex"]);
    assert_eq!(crawl.site().await["issues"]["warnings"], 1);
    assert!(crawl.items("/ignore-rules").await.is_empty());
}

#[tokio::test]
async fn a_pattern_rule_covers_pages_found_later() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/intern/a/"]);
    crawl.web.html("/intern/a/", "A", NOINDEX, "");
    crawl.run().await;

    let (status, rule) = crawl
        .app
        .post(
            &crawl.url("/ignore-rules"),
            json!({ "kind": "noindex", "path_pattern": "^/intern/" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{rule}");
    assert_eq!(rule["matching_issues"], 1);
    assert!(crawl.items("/issues").await.is_empty());

    // A second page under the pattern, and one outside of it.
    crawl
        .web
        .page("/", "Start", &["/intern/a/", "/intern/b/", "/offen/"]);
    crawl.web.html("/intern/b/", "B", NOINDEX, "");
    crawl.web.html("/offen/", "Offen", NOINDEX, "");
    crawl.rerun().await;

    assert_eq!(summary(&crawl.items("/issues").await), ["/offen/ noindex"]);
    let rules = crawl.items("/ignore-rules").await;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["matching_issues"], 2);
    assert_eq!(crawl.items("/ignore-rules?kind=noindex").await.len(), 1);
    assert!(crawl.items("/ignore-rules?kind=not_found").await.is_empty());
}

#[tokio::test]
async fn one_occurrence_can_be_ignored_alone() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/weg/", "/auch-weg/"]);
    crawl.run().await;

    let issues = crawl.items("/issues?kind=broken_link").await;
    let about_weg = issues
        .iter()
        .find(|issue| issue["details"]["target"] == "/weg/")
        .unwrap();
    let (status, rule) = crawl
        .app
        .post(
            &crawl.url(&format!("/issues/{}/ignore", about_weg["id"])),
            json!({ "scope": "issue" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{rule}");
    assert_eq!(rule["fingerprint"], "/weg/");

    let left = crawl.items("/issues?kind=broken_link").await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["details"]["target"], "/auch-weg/");
    assert_eq!(crawl.page("/").await["open_errors"], 1);
}

#[tokio::test]
async fn ignore_rules_are_validated() {
    let crawl = Crawl::new().await;
    let rules = crawl.url("/ignore-rules");

    for (body, field) in [
        (json!({ "kind": "tippfehler", "path": "/a/" }), "kind"),
        (json!({ "kind": "noindex" }), "path"),
        (json!({ "kind": "noindex", "path": "a" }), "path"),
        (
            json!({ "kind": "noindex", "path": "/a/", "path_pattern": "^/a/" }),
            "path_pattern",
        ),
        (
            json!({ "kind": "noindex", "path_pattern": "(" }),
            "path_pattern",
        ),
    ] {
        let (status, response) = crawl.app.post(&rules, body.clone()).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body}: {response}"
        );
        assert!(response["fields"][field].is_string(), "{body}: {response}");
    }
    let (status, _) = crawl
        .app
        .post(
            &rules,
            json!({ "kind": "noindex", "path": "/a/", "extra": 1 }),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, _) = crawl.app.delete(&crawl.url("/ignore-rules/99999")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = crawl
        .app
        .post_empty(&crawl.url("/issues/99999/ignore"))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = crawl
        .app
        .post(
            "/api/v1/sites/99999/ignore-rules",
            json!({ "kind": "noindex", "path": "/" }),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rules_survive_a_page_being_scrapped_and_found_again() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/impressum/"]);
    crawl.web.html("/impressum/", "Impressum", NOINDEX, "");
    crawl.run().await;
    crawl
        .app
        .post(
            &crawl.url("/ignore-rules"),
            json!({ "kind": "noindex", "path": "/impressum/" }),
        )
        .await;

    crawl.web.page("/", "Start", &[]);
    crawl.rerun().await;
    assert_eq!(crawl.paths().await, ["/"]);
    assert_eq!(crawl.items("/ignore-rules").await[0]["matching_issues"], 0);

    crawl.web.page("/", "Start", &["/impressum/"]);
    crawl.rerun().await;
    assert!(crawl.items("/issues").await.is_empty());
    assert_eq!(crawl.items("/issues?ignored=true").await.len(), 1);
}

#[tokio::test]
async fn html_over_the_size_limit_is_cut_off_and_reported() {
    const LIMIT: usize = 4096;
    let mut crawl = Crawl::new().await;
    crawl.ctx.fetcher = Arc::new(
        Fetcher::new(&Config {
            max_body_bytes: LIMIT,
            ..(*crawl.app.state.config).clone()
        })
        .unwrap(),
    );

    // One link before the limit, one behind it.
    let filler = "<p>Lorem ipsum dolor sit amet</p>".repeat(400);
    let content = format!(r#"<a href="/vorne/">vorne</a>{filler}<a href="/hinten/">hinten</a>"#);
    assert!(content.len() > LIMIT * 2);
    crawl.web.html("/", "Riesig", "", &content);
    crawl.web.page("/vorne/", "Vorne", &[]);
    crawl.web.page("/hinten/", "Hinten", &[]);
    crawl.run().await;

    assert_eq!(crawl.tags("/").await, ["page_too_large"]);
    assert_eq!(
        crawl.paths().await,
        ["/", "/vorne/"],
        "what is behind the limit is not seen"
    );

    let issues = crawl.items("/issues").await;
    assert_eq!(summary(&issues), ["/ page_too_large"]);
    let issue = &issues[0];
    assert_eq!(issue["severity"], "warning");
    assert_eq!(issue["details"]["limit_bytes"], LIMIT);
    // The test server names the full size, as most servers do for plain answers.
    let announced = issue["details"]["content_length"].as_u64().unwrap() as usize;
    assert!(announced > content.len());
    let message = issue["message"].as_str().unwrap();
    assert!(
        message.starts_with("The HTML is larger than 4 KB; the rest was cut off"),
        "{message}"
    );
    assert!(message.contains("the server announces"), "{message}");

    // A page of normal size resolves it.
    crawl.web.page("/", "Start", &["/vorne/", "/hinten/"]);
    crawl.rerun().await;
    assert_eq!(crawl.tags("/").await, ["ok"]);
    assert_eq!(crawl.paths().await, ["/", "/hinten/", "/vorne/"]);
}
