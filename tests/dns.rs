//! DNS tracking through the API: the records a site has, and the history of
//! their changes. The lookups themselves are not part of these tests; what
//! they would find is stored directly.

mod common;

use axum::http::StatusCode;
use common::TestApp;
use nachtwache::dns::{self, Observation};
use serde_json::{Value, json};

const DAY: i64 = 86_400;

fn seen(name: &str, record_type: &'static str, values: &[&str]) -> Observation {
    Observation {
        name: name.to_owned(),
        record_type,
        values: values.iter().map(|value| (*value).to_owned()).collect(),
    }
}

/// Stores what a lookup at `now` found. Returns the number of changes.
async fn store(app: &TestApp, site_id: i64, now: i64, observations: &[Observation]) -> u64 {
    dns::store(&app.state.db, site_id, observations, now + DAY, now)
        .await
        .unwrap()
}

async fn items(app: &TestApp, path: &str) -> Vec<Value> {
    let (status, body) = app.get(path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["items"].as_array().unwrap().clone()
}

#[tokio::test]
async fn the_first_lookup_is_the_starting_point_and_no_change() {
    let app = TestApp::new().await;
    let id = app.create_site("www.example.org").await;
    let base = format!("/api/v1/sites/{id}/dns");
    assert!(items(&app, &base).await.is_empty());

    let changes = store(
        &app,
        id,
        1_000,
        &[
            seen("www.example.org", "A", &["192.0.2.1"]),
            seen("www.example.org", "AAAA", &[]),
            seen("example.org", "TXT", &["v=spf1 -all"]),
            seen("_dmarc.example.org", "TXT", &["v=DMARC1; p=none"]),
        ],
    )
    .await;
    assert_eq!(changes, 0);

    // The host first, then its domain, then the names below it. A name and
    // type without a record is not listed.
    let records = items(&app, &base).await;
    let listed: Vec<_> = records
        .iter()
        .map(|record| {
            (
                record["name"].as_str().unwrap(),
                record["type"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("www.example.org", "A"),
            ("example.org", "TXT"),
            ("_dmarc.example.org", "TXT"),
        ]
    );
    assert_eq!(records[0]["values"], json!(["192.0.2.1"]));
    assert_eq!(records[0]["first_seen_at"], "1970-01-01T00:16:40Z");
    assert!(records[0]["changed_at"].is_null());

    assert!(items(&app, &format!("{base}/changes")).await.is_empty());
}

#[tokio::test]
async fn every_change_is_kept() {
    let app = TestApp::new().await;
    let id = app.create_site("www.example.org").await;
    let base = format!("/api/v1/sites/{id}/dns");
    let spf = "v=spf1 include:_spf.example.org -all";

    store(
        &app,
        id,
        1_000,
        &[
            seen("www.example.org", "A", &["192.0.2.1", "192.0.2.2"]),
            seen("www.example.org", "AAAA", &[]),
            seen("example.org", "TXT", &[spf, "google-site-verification=abc"]),
        ],
    )
    .await;

    // The next day: one address is replaced, an IPv6 address appears, and
    // the SPF record is gone. The same values again are no change.
    let changes = store(
        &app,
        id,
        1_000 + DAY,
        &[
            seen("www.example.org", "A", &["192.0.2.2", "192.0.2.9"]),
            seen("www.example.org", "AAAA", &["2001:db8::1"]),
            seen("example.org", "TXT", &["google-site-verification=abc"]),
        ],
    )
    .await;
    assert_eq!(changes, 3);
    let changes = store(
        &app,
        id,
        1_000 + 2 * DAY,
        &[seen("www.example.org", "A", &["192.0.2.2", "192.0.2.9"])],
    )
    .await;
    assert_eq!(changes, 0);

    let records = items(&app, &base).await;
    assert_eq!(records[0]["values"], json!(["192.0.2.2", "192.0.2.9"]));
    assert_eq!(records[0]["changed_at"], "1970-01-02T00:16:40Z");
    assert_eq!(records[0]["checked_at"], "1970-01-03T00:16:40Z");
    // A lookup that did not ask for a record says nothing about it.
    assert_eq!(records[2]["checked_at"], "1970-01-02T00:16:40Z");

    let changes = items(&app, &format!("{base}/changes?type=a")).await;
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["name"], "www.example.org");
    assert_eq!(changes[0]["old_values"], json!(["192.0.2.1", "192.0.2.2"]));
    assert_eq!(changes[0]["new_values"], json!(["192.0.2.2", "192.0.2.9"]));
    assert_eq!(changes[0]["added"], json!(["192.0.2.9"]));
    assert_eq!(changes[0]["removed"], json!(["192.0.2.1"]));
    assert_eq!(changes[0]["changed_at"], "1970-01-02T00:16:40Z");

    // A record that appears and one that goes are changes like any other.
    let changes = items(&app, &format!("{base}/changes?name=example.org")).await;
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["removed"], json!([spf]));
    assert_eq!(changes[0]["added"], json!([]));

    let (_, all) = app.get(&format!("{base}/changes?limit=2")).await;
    assert_eq!(all["total"], 3);
    assert!(all["links"]["next"].is_string());
}

#[tokio::test]
async fn a_lookup_can_be_asked_for_and_records_go_with_their_site() {
    let app = TestApp::new().await;
    let id = app.create_site("example.org").await;
    store(&app, id, 1_000, &[seen("example.org", "A", &["192.0.2.1"])]).await;

    let next_check = || async {
        sqlx::query_scalar::<_, Option<i64>>("SELECT dns_check_at FROM sites WHERE id = ?")
            .bind(id)
            .fetch_one(&app.state.db)
            .await
            .unwrap()
    };
    assert_eq!(next_check().await, Some(1_000 + DAY));

    let (status, _) = app
        .post_empty(&format!("/api/v1/sites/{id}/dns/check"))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(next_check().await, None, "due at once");

    // A development or staging site is not tracked: it is never due, and a
    // lookup cannot be asked for. Its lists are there, and empty.
    let (_, staging) = app
        .post(
            "/api/v1/sites",
            json!({ "url": "staging.example.org", "expect_noindex": true }),
        )
        .await;
    let staging_id = staging["id"].as_i64().unwrap();
    let due: Vec<i64> = nachtwache::db::dns::due_sites(&app.state.db, i64::MAX)
        .await
        .unwrap()
        .into_iter()
        .map(|site| site.id)
        .collect();
    assert_eq!(due, [id]);
    let (status, body) = app
        .post_empty(&format!("/api/v1/sites/{staging_id}/dns/check"))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        items(&app, &format!("/api/v1/sites/{staging_id}/dns"))
            .await
            .is_empty()
    );

    for path in ["dns", "dns/changes"] {
        let (status, _) = app.get(&format!("/api/v1/sites/9999/{path}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    let (status, _) = app.post_empty("/api/v1/sites/9999/dns/check").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = app.delete(&format!("/api/v1/sites/{id}")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM dns_records")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    assert_eq!(left, 0);
}
