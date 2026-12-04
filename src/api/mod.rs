//! The JSON API under `/api/v1`. See `docs/api.md`.
//!
//! Handlers hold no SQL: they validate input, call into [`crate::db`] and map
//! rows to their own response types.

mod auth;
pub mod error;
mod extract;
mod ignore_rules;
mod issues;
mod pages;
pub mod pagination;
mod sites;
mod system;

use axum::Router;
use axum::middleware;
use axum::routing::get;
use tower_http::trace::TraceLayer;

use crate::app::AppState;
use error::ApiError;

/// Builds the complete router of the application.
pub fn router(state: AppState) -> Router {
    let protected = Router::new()
        .merge(sites::routes())
        .merge(pages::routes())
        .merge(issues::routes())
        .merge(ignore_rules::routes())
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_token,
        ));

    let v1 = Router::new()
        .route("/health", get(system::health))
        .merge(protected)
        .fallback(not_found);

    Router::new()
        .nest("/api/v1", v1)
        .fallback(not_found)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn not_found() -> ApiError {
    ApiError::NotFound("no such endpoint".to_owned())
}
