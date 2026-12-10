//! Site endpoints: authentication, CRUD, validation, derived state, crawl control.

mod common;

use axum::http::{Method, StatusCode};
use common::{TOKEN, TestApp};
use serde_json::{Value, json};

// --- authentication -------------------------------------------------------

#[tokio::test]
async fn health_needs_no_token() {
    let app = TestApp::new().await;
    let (status, body) = app.send(Method::GET, "/api/v1/health", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
}

#[tokio::test]
async fn everything_else_needs_a_valid_token() {
    let app = TestApp::new().await;

    for token in [None, Some("wrong-token-0123456789"), Some("")] {
        let (status, body) = app.send(Method::GET, "/api/v1/sites", token, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "token {token:?}");
        assert_eq!(body["error"], "unauthorized");
    }

    let (status, _) = app
        .send(Method::GET, "/api/v1/sites", Some(TOKEN), None)
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn unknown_paths_are_json_404s() {
    let app = TestApp::new().await;
    for path in ["/api/v1/nothing", "/elsewhere", "/api/v1/sites/abc"] {
        let (status, body) = app.get(path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body["error"], "not_found", "{path}");
    }
}

// --- create ---------------------------------------------------------------

#[tokio::test]
async fn create_reduces_the_url_to_its_origin() {
    let app = TestApp::new().await;
    let (status, site) = app
        .post(
            "/api/v1/sites",
            json!({ "url": "Example.org/some/page?x=1" }),
        )
        .await;

    assert_eq!(status, StatusCode::CREATED, "{site}");
    assert_eq!(site["origin"], "https://example.org");
    assert_eq!(site["name"], "example.org");
    assert_eq!(site["expect_noindex"], false);
    assert_eq!(site["always_scan"], json!(["/"]));
    assert_eq!(site["settings"]["pages_per_minute"], 10);
    assert_eq!(site["settings"]["max_pages"], 5000);
    // Starts with the usual tracking parameters.
    let ignored = site["settings"]["canonical_ignore_params"]
        .as_array()
        .unwrap();
    assert!(ignored.contains(&json!("utm_source")), "{ignored:?}");
    // And with the usual pagination wrappers.
    let selectors = site["settings"]["pagination_selectors"].as_array().unwrap();
    assert!(selectors.contains(&json!(".pagination")), "{selectors:?}");
    assert!(site["created_at"].as_str().unwrap().ends_with('Z'));
}

#[tokio::test]
async fn create_accepts_name_flags_and_partial_settings() {
    let app = TestApp::new().await;
    let (status, site) = app
        .post(
            "/api/v1/sites",
            json!({
                "url": "http://staging.example.org:8080",
                "name": "  Staging  ",
                "expect_noindex": true,
                "always_scan": ["/", "/kontakt/"],
                "settings": { "max_pages": 200, "exclude_patterns": ["^/suche/"] }
            }),
        )
        .await;

    assert_eq!(status, StatusCode::CREATED, "{site}");
    assert_eq!(site["origin"], "http://staging.example.org:8080");
    assert_eq!(site["name"], "Staging");
    assert_eq!(site["expect_noindex"], true);
    assert_eq!(site["always_scan"], json!(["/", "/kontakt/"]));
    assert_eq!(site["settings"]["max_pages"], 200);
    assert_eq!(site["settings"]["exclude_patterns"], json!(["^/suche/"]));
    // Untouched settings keep their defaults.
    assert_eq!(site["settings"]["pages_per_minute"], 10);
    assert_eq!(site["crawl"]["pages_total"], 2);
}

#[tokio::test]
async fn a_new_site_is_due_for_crawling() {
    let app = TestApp::new().await;
    let (_, site) = app
        .post("/api/v1/sites", json!({ "url": "example.org" }))
        .await;

    // Its one page was never scanned; the first crawl is about to begin.
    assert_eq!(site["state"], "crawling");
    assert_eq!(site["crawl"]["pages_new"], 1);
    assert_eq!(site["crawl"]["pages_per_minute"], 10.0);
    assert_eq!(site["crawl"]["pages_total"], 1);
    assert_eq!(site["crawl"]["pages_queued"], 1);
    assert_eq!(site["crawl"]["pages_retrying"], 0);
    assert!(site["crawl"]["started_at"].is_null());
    assert!(site["crawl"]["last_duration_s"].is_null());
    assert!(site["crawl"]["last_scan_at"].is_null());
    assert_eq!(
        site["issues"],
        json!({ "errors": 0, "warnings": 0, "pages_with_issues": 0 })
    );
}

#[tokio::test]
async fn the_same_origin_cannot_be_added_twice() {
    let app = TestApp::new().await;
    app.create_site("https://example.org/a").await;

    let (status, body) = app
        .post("/api/v1/sites", json!({ "url": "example.org/b" }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "conflict");

    // Another scheme or port is another origin.
    app.create_site("http://example.org").await;
    app.create_site("https://example.org:8443").await;
}

#[tokio::test]
async fn invalid_input_is_reported_per_field() {
    let app = TestApp::new().await;
    let (status, body) = app
        .post(
            "/api/v1/sites",
            json!({
                "url": "ftp://example.org",
                "name": "   ",
                "always_scan": ["no-slash"],
                "settings": {
                    "pages_per_minute": 0,
                    "exclude_patterns": ["(unclosed"],
                    "pagination_selectors": ["ul["],
                    "notify_emails": ["nope"]
                }
            }),
        )
        .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "validation_failed");
    let fields = body["fields"].as_object().unwrap();
    for field in [
        "url",
        "name",
        "always_scan",
        "settings.pages_per_minute",
        "settings.exclude_patterns",
        "settings.pagination_selectors",
        "settings.notify_emails",
    ] {
        assert!(fields.contains_key(field), "missing `{field}` in {body}");
    }

    let (_, list) = app.get("/api/v1/sites").await;
    assert_eq!(list["total"], 0, "nothing may be created");
}

#[tokio::test]
async fn malformed_and_unknown_input_is_rejected() {
    let app = TestApp::new().await;

    let (status, body) = app
        .post(
            "/api/v1/sites",
            json!({ "url": "example.org", "nmae": "typo" }),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["message"].as_str().unwrap().contains("nmae"));

    let (status, body) = app.post("/api/v1/sites", json!({ "name": "no url" })).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    let (status, body) = app.post_empty("/api/v1/sites").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "bad_request");
}

// --- read, update, delete -------------------------------------------------

#[tokio::test]
async fn show_returns_the_site_or_404() {
    let app = TestApp::new().await;
    let id = app.create_site("example.org").await;

    let (status, site) = app.get(&format!("/api/v1/sites/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(site["id"], id);

    let (status, body) = app.get("/api/v1/sites/9999").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], "site 9999 does not exist");
}

#[tokio::test]
async fn patch_changes_only_what_is_given() {
    let app = TestApp::new().await;
    let id = app.create_site("example.org").await;
    let path = format!("/api/v1/sites/{id}");

    let (status, site) = app
        .patch(
            &path,
            json!({
                "name": "Example GmbH",
                "expect_noindex": true,
                "settings": {
                    "max_pages": 100,
                    "error_patterns": ["Fehler \\d+"],
                    "canonical_ignore_params": ["utm_source", "^tw_"]
                }
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{site}");
    assert_eq!(
        site["settings"]["canonical_ignore_params"],
        json!(["utm_source", "^tw_"])
    );
    assert_eq!(site["name"], "Example GmbH");
    assert_eq!(site["expect_noindex"], true);
    assert_eq!(site["settings"]["max_pages"], 100);
    assert_eq!(site["settings"]["error_patterns"], json!(["Fehler \\d+"]));
    assert_eq!(site["settings"]["pages_per_minute"], 10);
    assert_eq!(site["origin"], "https://example.org");

    // A second patch keeps what the first one set.
    let (_, site) = app
        .patch(&path, json!({ "settings": { "pages_per_minute": 30 } }))
        .await;
    assert_eq!(site["name"], "Example GmbH");
    assert_eq!(site["settings"]["max_pages"], 100);
    assert_eq!(site["settings"]["pages_per_minute"], 30);
    assert_eq!(site["crawl"]["pages_per_minute"], 30.0);
}

#[tokio::test]
async fn patch_validates_against_the_merged_settings() {
    let app = TestApp::new().await;
    let id = app.create_site("example.org").await;
    let path = format!("/api/v1/sites/{id}");

    let (status, body) = app
        .patch(&path, json!({ "settings": { "pages_per_minute": 601 } }))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["fields"]["settings.pages_per_minute"].is_string());

    // The settings that were replaced by the rate are no longer known.
    let (status, body) = app
        .patch(&path, json!({ "settings": { "interval_min_s": 30 } }))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    let (status, _) = app
        .patch(&path, json!({ "origin": "https://other.org" }))
        .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "origin is not changeable"
    );

    let (status, _) = app
        .patch("/api/v1/sites/9999", json!({ "name": "x" }))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn patch_syncs_the_always_scan_pages() {
    let app = TestApp::new().await;
    let id = app.create_site("example.org").await;
    let path = format!("/api/v1/sites/{id}");

    let (_, site) = app
        .patch(
            &path,
            json!({ "always_scan": ["/", "/kontakt/", "/kontakt/"] }),
        )
        .await;
    assert_eq!(site["always_scan"], json!(["/", "/kontakt/"]));
    assert_eq!(site["crawl"]["pages_total"], 2);

    // A path that is no longer listed loses the flag, but the page stays.
    let (_, site) = app
        .patch(&path, json!({ "always_scan": ["/kontakt/"] }))
        .await;
    assert_eq!(site["always_scan"], json!(["/kontakt/"]));
    assert_eq!(site["crawl"]["pages_total"], 2);

    let (status, _) = app.patch(&path, json!({ "always_scan": [] })).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn delete_removes_the_site_and_its_pages() {
    let app = TestApp::new().await;
    let id = app.create_site("example.org").await;
    let path = format!("/api/v1/sites/{id}");

    let (status, body) = app.delete(&path).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(body, Value::Null);

    let (status, _) = app.get(&path).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = app.delete(&path).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let pages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pages")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    assert_eq!(pages, 0, "pages are deleted with their site");

    // The origin is free again.
    app.create_site("example.org").await;
}

// --- state and crawl control ----------------------------------------------

async fn state_of(app: &TestApp, id: i64) -> Value {
    let (status, site) = app.get(&format!("/api/v1/sites/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    site
}

/// Pretends the first crawl of the site has just ended, after a minute.
async fn finish_all_pages(app: &TestApp, id: i64) {
    sqlx::query(
        "UPDATE pages SET last_scanned_at = unixepoch(), next_scan_at = NULL, crawl_seq = 1
         WHERE site_id = ?",
    )
    .bind(id)
    .execute(&app.state.db)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE sites SET crawl_seq = 1, crawl_started_at = unixepoch() - 60,
                          crawl_finished_at = unixepoch(), last_crawl_s = 60, last_crawl_pages = 1
         WHERE id = ?",
    )
    .bind(id)
    .execute(&app.state.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_site_with_nothing_due_is_idle() {
    let app = TestApp::new().await;
    let id = app.create_site("example.org").await;
    finish_all_pages(&app, id).await;

    let site = state_of(&app, id).await;
    assert_eq!(site["state"], "idle");
    assert_eq!(site["crawl"]["pages_queued"], 0);
    assert!(site["crawl"]["last_scan_at"].is_string());
    // How long the crawl took, and when the next one begins: a day after
    // this one began.
    assert_eq!(site["crawl"]["last_duration_s"], 60);
    assert_eq!(site["crawl"]["last_pages"], 1);
    assert!(site["crawl"]["finished_at"].is_string());
    let at = |field: &str| {
        site["crawl"][field]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second()
    };
    assert_eq!(at("next_crawl_at"), at("started_at") + 86_400);
}

#[tokio::test]
async fn stop_and_start() {
    let app = TestApp::new().await;
    let id = app.create_site("example.org").await;
    let base = format!("/api/v1/sites/{id}");

    let (status, site) = app.post_empty(&format!("{base}/stop")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(site["state"], "stopped");
    // Stopping twice changes nothing.
    let (_, site) = app.post_empty(&format!("{base}/stop")).await;
    assert_eq!(site["state"], "stopped");

    let (status, site) = app.post_empty(&format!("{base}/start")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(site["state"], "crawling");

    for action in ["start", "stop", "rescan"] {
        let (status, _) = app
            .post_empty(&format!("/api/v1/sites/9999/{action}"))
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{action}");
    }
}

#[tokio::test]
async fn start_is_a_noop_for_a_site_that_is_not_stopped() {
    let app = TestApp::new().await;
    let id = app.create_site("example.org").await;
    finish_all_pages(&app, id).await;
    let before = state_of(&app, id).await;
    assert_eq!(before["state"], "idle");

    let (status, after) = app.post_empty(&format!("/api/v1/sites/{id}/start")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after, before, "nothing is rescheduled or touched");
}

#[tokio::test]
async fn rescan_makes_everything_due_and_resets_throttling() {
    let app = TestApp::new().await;
    let id = app.create_site("example.org").await;
    let base = format!("/api/v1/sites/{id}");
    finish_all_pages(&app, id).await;

    sqlx::query(
        "UPDATE sites SET stopped = 1, throttle_factor = 4, backoff_until = unixepoch() + 600
         WHERE id = ?",
    )
    .bind(id)
    .execute(&app.state.db)
    .await
    .unwrap();
    assert_eq!(state_of(&app, id).await["state"], "stopped");

    let (status, site) = app.post_empty(&format!("{base}/rescan")).await;
    assert_eq!(status, StatusCode::OK, "{site}");
    assert_eq!(site["state"], "crawling");
    assert_eq!(site["crawl"]["pages_queued"], 1);
    assert_eq!(site["crawl"]["pages_new"], 0);
    assert_eq!(site["crawl"]["pages_per_minute"], 10.0);
    assert!(site["crawl"]["throttled_until"].is_null());
    // A new crawl runs; the last one keeps its numbers until this one ends.
    assert!(site["crawl"]["finished_at"].is_null());
    assert!(site["crawl"]["next_crawl_at"].is_null());
    assert_eq!(site["crawl"]["last_duration_s"], 60);
    // The page is kept, with its history.
    assert!(site["crawl"]["last_scan_at"].is_string());
}

#[tokio::test]
async fn a_slowed_down_site_is_throttled() {
    let app = TestApp::new().await;
    let id = app.create_site("example.org").await;
    sqlx::query(
        "UPDATE sites SET throttle_factor = 2, backoff_until = unixepoch() + 600 WHERE id = ?",
    )
    .bind(id)
    .execute(&app.state.db)
    .await
    .unwrap();

    let site = state_of(&app, id).await;
    assert_eq!(site["state"], "throttled");
    // The slow-down halves the rate; the setting stays what it is.
    assert_eq!(site["crawl"]["pages_per_minute"], 5.0);
    assert_eq!(site["settings"]["pages_per_minute"], 10);
    assert!(site["crawl"]["throttled_until"].is_string());
}

#[tokio::test]
async fn rescan_can_forget_all_pages() {
    let app = TestApp::new().await;
    let id = app.create_site("example.org").await;
    let base = format!("/api/v1/sites/{id}");

    // A page the crawler found, and an issue on it.
    sqlx::query(
        "INSERT INTO pages (site_id, path, source_kind, source_page_id, discovered_at, next_scan_at)
         SELECT ?, '/found/', 'link', id, 0, 0 FROM pages WHERE site_id = ? AND path = '/'",
    )
    .bind(id)
    .bind(id)
    .execute(&app.state.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO issues (site_id, page_id, kind, severity, message, first_seen_at, last_seen_at)
         SELECT ?, id, 'not_found', 'error', 'gone', 0, 0 FROM pages WHERE path = '/found/'",
    )
    .bind(id)
    .execute(&app.state.db)
    .await
    .unwrap();
    let site = state_of(&app, id).await;
    assert_eq!(site["crawl"]["pages_total"], 2);
    assert_eq!(site["issues"]["errors"], 1);

    let (status, site) = app
        .post(&format!("{base}/rescan"), json!({ "forget_pages": true }))
        .await;
    assert_eq!(status, StatusCode::OK, "{site}");
    assert_eq!(site["crawl"]["pages_total"], 1, "only the seed is left");
    assert_eq!(site["always_scan"], json!(["/"]));
    assert_eq!(site["issues"]["errors"], 0);
    assert!(site["crawl"]["last_scan_at"].is_null());

    let (status, _) = app
        .post(&format!("{base}/rescan"), json!({ "forget": true }))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "unknown option");
}
