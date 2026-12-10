//! The common list envelope, exercised through the site list.

mod common;

use axum::http::StatusCode;
use common::TestApp;
use serde_json::Value;

async fn app_with_sites(names: &[&str]) -> TestApp {
    let app = TestApp::new().await;
    for name in names {
        app.create_site(&format!("https://{name}.example.org"))
            .await;
    }
    app
}

fn names(list: &Value) -> Vec<&str> {
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|site| site["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn an_empty_list_is_still_an_envelope() {
    let app = TestApp::new().await;
    let (status, list) = app.get("/api/v1/sites").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"], serde_json::json!([]));
    assert_eq!(list["total"], 0);
    assert_eq!(list["limit"], 50);
    assert_eq!(list["offset"], 0);
    assert_eq!(list["links"]["self"], "/api/v1/sites?limit=50&offset=0");
    assert!(list["links"]["prev"].is_null());
    assert!(list["links"]["next"].is_null());
}

#[tokio::test]
async fn following_next_visits_every_item_once() {
    let app = app_with_sites(&["a", "b", "c", "d", "e"]).await;

    let mut seen = Vec::new();
    let mut next = Some("/api/v1/sites?limit=2".to_owned());
    let mut requests = 0;
    while let Some(path) = next {
        let (status, list) = app.get(&path).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["total"], 5);
        seen.extend(names(&list).into_iter().map(str::to_owned));
        next = list["links"]["next"].as_str().map(str::to_owned);
        requests += 1;
    }

    assert_eq!(requests, 3);
    assert_eq!(
        seen,
        [
            "a.example.org",
            "b.example.org",
            "c.example.org",
            "d.example.org",
            "e.example.org"
        ]
    );
}

#[tokio::test]
async fn prev_leads_back() {
    let app = app_with_sites(&["a", "b", "c"]).await;

    let (_, last) = app.get("/api/v1/sites?limit=2&offset=2").await;
    assert_eq!(names(&last), ["c.example.org"]);
    assert!(last["links"]["next"].is_null());

    let (_, first) = app.get(last["links"]["prev"].as_str().unwrap()).await;
    assert_eq!(names(&first), ["a.example.org", "b.example.org"]);
    assert!(first["links"]["prev"].is_null());
}

#[tokio::test]
async fn filters_narrow_the_total_and_survive_in_the_links() {
    let app = app_with_sites(&["shop-a", "shop-b", "shop-c", "blog"]).await;

    let (status, list) = app.get("/api/v1/sites?q=shop&limit=2&sort=name").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["total"], 3);
    assert_eq!(names(&list), ["shop-a.example.org", "shop-b.example.org"]);
    assert_eq!(
        list["links"]["next"],
        "/api/v1/sites?q=shop&sort=name&limit=2&offset=2"
    );

    let (_, rest) = app.get(list["links"]["next"].as_str().unwrap()).await;
    assert_eq!(names(&rest), ["shop-c.example.org"]);
}

#[tokio::test]
async fn search_treats_like_wildcards_literally() {
    let app = app_with_sites(&["a", "b"]).await;
    let (_, list) = app.get("/api/v1/sites?q=%25").await;
    assert_eq!(list["total"], 0, "`%` must not match everything");
}

#[tokio::test]
async fn state_filter_accepts_several_values() {
    let app = app_with_sites(&["a", "b", "c"]).await;
    let (_, all) = app.get("/api/v1/sites").await;
    let stopped_id = all["items"][1]["id"].as_i64().unwrap();
    app.post_empty(&format!("/api/v1/sites/{stopped_id}/stop"))
        .await;

    let (_, list) = app.get("/api/v1/sites?state=stopped").await;
    assert_eq!(names(&list), ["b.example.org"]);

    // New sites are about to be crawled.
    let (_, list) = app.get("/api/v1/sites?state=crawling").await;
    assert_eq!(list["total"], 2);
    let (_, list) = app.get("/api/v1/sites?state=idle").await;
    assert_eq!(list["total"], 0);

    let (_, list) = app.get("/api/v1/sites?state=crawling&state=stopped").await;
    assert_eq!(list["total"], 3);

    // A state that no longer exists is not a filter.
    let (status, _) = app.get("/api/v1/sites?state=discovering").await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);

    let (_, list) = app.get("/api/v1/sites?has_issues=true").await;
    assert_eq!(list["total"], 0);
    let (_, list) = app.get("/api/v1/sites?has_issues=false").await;
    assert_eq!(list["total"], 3);
}

#[tokio::test]
async fn limit_is_clamped_and_bad_parameters_are_rejected() {
    let app = app_with_sites(&["a"]).await;

    let (status, list) = app.get("/api/v1/sites?limit=100000").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["limit"], 500);

    for query in [
        "limit=0",
        "limit=abc",
        "offset=-1",
        "state=running",
        "has_issues=maybe",
        "sort=color",
    ] {
        let (status, body) = app.get(&format!("/api/v1/sites?{query}")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}: {body}");
        assert_eq!(body["error"], "validation_failed", "{query}");
    }
}

#[tokio::test]
async fn an_offset_past_the_end_is_an_empty_page() {
    let app = app_with_sites(&["a", "b"]).await;
    let (status, list) = app.get("/api/v1/sites?limit=10&offset=50").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"], serde_json::json!([]));
    assert_eq!(list["total"], 2);
    assert!(list["links"]["next"].is_null());
    assert_eq!(list["links"]["prev"], "/api/v1/sites?limit=10&offset=40");
}
