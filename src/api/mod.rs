//! The JSON API under `/api/v1`. See `docs/api.md`.
//!
//! Handlers hold no SQL: they validate input, call into [`crate::db`] and map
//! rows to their own response types.

mod auth;
mod dns;
pub mod error;
mod extract;
mod ignore_rules;
mod issues;
mod pages;
pub mod pagination;
mod report;
mod sites;
mod system;

use std::time::Duration;

use axum::Router;
use axum::http::{HeaderValue, Method, header};
use axum::middleware;
use axum::routing::get;
use tower_http::cors::CorsLayer;
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;

use crate::app::AppState;
use crate::config::Config;
use error::ApiError;

/// Builds the complete router of the application.
pub fn router(state: AppState) -> Router {
    let protected = Router::new()
        .merge(sites::routes())
        .merge(pages::routes())
        .merge(issues::routes())
        .merge(ignore_rules::routes())
        .merge(dns::routes())
        .merge(report::routes())
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_token,
        ));

    let mut v1 = Router::new()
        .route("/health", get(system::health))
        .merge(protected)
        .fallback(not_found);
    if let Some(cors) = cors_layer(&state.config) {
        // Outermost on the API, so that preflight requests (which carry no
        // token) are answered before the token check.
        v1 = v1.layer(cors);
    }

    let app = Router::new().nest("/api/v1", v1);
    let app = match &state.config.static_dir {
        Some(dir) => app.fallback_service(ServeDir::new(dir)),
        None => app.fallback(not_found),
    };
    app.layer(TraceLayer::new_for_http()).with_state(state)
}

/// Lets pages of the configured origins call the API from a browser. No
/// cookies are involved: the token travels in the `Authorization` header.
fn cors_layer(config: &Config) -> Option<CorsLayer> {
    let origins: Vec<HeaderValue> = config
        .cors_origins
        .iter()
        .filter_map(|origin| HeaderValue::from_str(origin).ok())
        .collect();
    if origins.is_empty() {
        return None;
    }
    Some(
        CorsLayer::new()
            .allow_origin(origins)
            .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::DELETE])
            .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
            .max_age(Duration::from_secs(3600)),
    )
}

async fn not_found() -> ApiError {
    ApiError::NotFound("no such endpoint".to_owned())
}
