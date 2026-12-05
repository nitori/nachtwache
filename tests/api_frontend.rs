//! What the admin frontend needs from the server besides the endpoints every
//! client uses: the list of kinds, CORS for another domain, and the static
//! files in development.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::{TOKEN, TestApp};

const ADMIN: &str = "https://admin.example.org";

fn request(method: Method, path: &str) -> axum::http::request::Builder {
    Request::builder().method(method).uri(path)
}

#[tokio::test]
async fn kinds_lists_page_and_site_kinds() {
    let app = TestApp::new().await;

    let (status, body) = app.get("/api/v1/kinds?limit=500").await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().unwrap();
    assert_eq!(body["total"].as_i64().unwrap() as usize, items.len());

    let scope_of = |kind: &str| {
        items
            .iter()
            .find(|item| item["kind"] == kind)
            .map(|item| item["scope"].as_str().unwrap().to_owned())
    };
    assert_eq!(scope_of("not_found").as_deref(), Some("page"));
    assert_eq!(scope_of("broken_link").as_deref(), Some("page"));
    assert_eq!(scope_of("sitemap_invalid").as_deref(), Some("site"));
    assert_eq!(scope_of("nonsense"), None);

    // Every kind it lists is accepted where kinds are entered.
    let kinds: Vec<&str> = items
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect();
    let site = app.create_site("https://example.org").await;
    let (status, body) = app
        .patch(
            &format!("/api/v1/sites/{site}"),
            serde_json::json!({ "settings": { "disabled_checks": kinds } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn kinds_is_a_paged_list_and_needs_a_token() {
    let app = TestApp::new().await;

    let (_, first) = app.get("/api/v1/kinds?limit=2").await;
    assert_eq!(first["items"].as_array().unwrap().len(), 2);
    assert!(first["links"]["prev"].is_null());
    let next = first["links"]["next"].as_str().unwrap();

    let (_, second) = app.get(next).await;
    assert_eq!(second["offset"], 2);
    assert_ne!(first["items"][0]["kind"], second["items"][0]["kind"]);

    let (status, _) = app.send(Method::GET, "/api/v1/kinds", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_configured_origin_may_call_the_api_from_a_browser() {
    let app = TestApp::with_config(|config| config.cors_origins = vec![ADMIN.to_owned()]).await;

    // The preflight request carries no token and must not need one.
    let preflight = request(Method::OPTIONS, "/api/v1/sites/1")
        .header(header::ORIGIN, ADMIN)
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "PATCH")
        .header(
            header::ACCESS_CONTROL_REQUEST_HEADERS,
            "authorization,content-type",
        )
        .body(Body::empty())
        .unwrap();
    let (status, headers, _) = app.raw(preflight).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], ADMIN);
    let methods = headers[header::ACCESS_CONTROL_ALLOW_METHODS]
        .to_str()
        .unwrap();
    assert!(methods.contains("PATCH") && methods.contains("DELETE"));
    let allowed = headers[header::ACCESS_CONTROL_ALLOW_HEADERS]
        .to_str()
        .unwrap()
        .to_ascii_lowercase();
    assert!(allowed.contains("authorization") && allowed.contains("content-type"));

    // The call itself still needs the token, and its answer is readable.
    let call = |token: Option<&str>| {
        let mut builder = request(Method::GET, "/api/v1/sites").header(header::ORIGIN, ADMIN);
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        builder.body(Body::empty()).unwrap()
    };
    let (status, headers, _) = app.raw(call(Some(TOKEN))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], ADMIN);

    let (status, headers, _) = app.raw(call(None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Without the header the frontend could not even read why it failed.
    assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], ADMIN);
}

#[tokio::test]
async fn other_origins_get_no_cors_headers() {
    let get = |origin: &str| {
        request(Method::GET, "/api/v1/health")
            .header(header::ORIGIN, origin)
            .body(Body::empty())
            .unwrap()
    };

    let app = TestApp::with_config(|config| config.cors_origins = vec![ADMIN.to_owned()]).await;
    let (status, headers, _) = app.raw(get("https://evil.example.org")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!headers.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));

    // Nothing configured: no CORS at all, the default.
    let app = TestApp::new().await;
    let (_, headers, _) = app.raw(get(ADMIN)).await;
    assert!(!headers.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
}

#[tokio::test]
async fn static_dir_serves_the_frontend_next_to_the_api() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<h1>frontend</h1>").unwrap();
    std::fs::create_dir(dir.path().join("js")).unwrap();
    std::fs::write(dir.path().join("js/main.js"), "export {};").unwrap();

    let static_dir = dir.path().to_owned();
    let app = TestApp::with_config(|config| config.static_dir = Some(static_dir)).await;
    let get = |path: &str| request(Method::GET, path).body(Body::empty()).unwrap();

    let (status, headers, body) = app.raw(get("/")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert_eq!(body, "<h1>frontend</h1>");

    let (status, headers, _) = app.raw(get("/js/main.js")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("javascript")
    );

    let (status, _, _) = app.raw(get("/missing.js")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The API is untouched: still JSON, still its own 404.
    let (status, body) = app.get("/api/v1/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "not_found");
    let (status, _) = app.get("/api/v1/health").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn without_static_dir_only_the_api_answers() {
    let app = TestApp::new().await;
    let (status, body) = app.get("/").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "not_found");
}
