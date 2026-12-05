//! Shared helpers of the integration tests: the application on a temporary
//! database, driven through its router without a network socket.

#![allow(dead_code)]

pub mod crawl;
pub mod fixture_site;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use nachtwache::api;
use nachtwache::app::AppState;
use nachtwache::config::Config;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

pub const TOKEN: &str = "test-token-0123456789";

pub struct TestApp {
    router: Router,
    pub state: AppState,
    /// Deleted when the test ends.
    _var_dir: TempDir,
}

impl TestApp {
    pub async fn new() -> Self {
        Self::with_config(|_| {}).await
    }

    /// The application with changed installation settings.
    pub async fn with_config(change: impl FnOnce(&mut Config)) -> Self {
        let var_dir = tempfile::tempdir().expect("temp dir");
        let mut config = Config {
            api_tokens: vec![TOKEN.to_owned()],
            var_dir: var_dir.path().to_owned(),
            // The crawl tests hit one local server many times in a row.
            per_ip_max_per_minute: 0,
            request_timeout_s: 5,
            ..Config::default()
        };
        change(&mut config);
        let state = AppState::new(config).await.expect("app state");
        Self {
            router: api::router(state.clone()),
            state,
            _var_dir: var_dir,
        }
    }

    /// Sends a request and returns the status and the JSON body (`Null` if empty).
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = match body {
            Some(json) => request
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json.to_string())),
            None => request.body(Body::empty()),
        }
        .expect("request");

        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("response");
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                panic!("response is not JSON: {}", String::from_utf8_lossy(&bytes))
            })
        };
        (status, json)
    }

    /// Sends any request and returns the response as it is, for tests about
    /// headers and bodies that are not JSON.
    pub async fn raw(&self, request: Request<Body>) -> (StatusCode, HeaderMap, String) {
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        (
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    }

    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.send(Method::GET, path, Some(TOKEN), None).await
    }

    pub async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(Method::POST, path, Some(TOKEN), Some(body)).await
    }

    /// A POST without a body, as for `start` and `stop`.
    pub async fn post_empty(&self, path: &str) -> (StatusCode, Value) {
        self.send(Method::POST, path, Some(TOKEN), None).await
    }

    pub async fn patch(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(Method::PATCH, path, Some(TOKEN), Some(body))
            .await
    }

    pub async fn delete(&self, path: &str) -> (StatusCode, Value) {
        self.send(Method::DELETE, path, Some(TOKEN), None).await
    }

    /// Creates a site and returns its id.
    pub async fn create_site(&self, url: &str) -> i64 {
        let (status, body) = self
            .post("/api/v1/sites", serde_json::json!({ "url": url }))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_i64().expect("site id")
    }
}
