//! The DNS records of a site and the history of their changes. See
//! `docs/api.md`.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;

use super::error::{ApiError, ApiResult};
use super::extract::ApiPath;
use super::pagination::{ListQuery, Paginated};
use super::sites::{require_site, site_not_found};
use crate::app::AppState;
use crate::db;
use crate::db::dns::{ChangeFilter, DnsChangeRow, DnsRecordRow};
use crate::time::ApiTime;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/sites/{site_id}/dns", get(records))
        .route("/sites/{site_id}/dns/changes", get(changes))
        .route("/sites/{site_id}/dns/check", post(check))
}

/// The DNS record object of the API: the values of one name and type.
#[derive(Debug, Serialize)]
struct RecordResponse {
    name: String,
    #[serde(rename = "type")]
    record_type: String,
    values: Vec<String>,
    first_seen_at: ApiTime,
    checked_at: ApiTime,
    /// `null` if the values are the ones of the first lookup.
    changed_at: Option<ApiTime>,
}

impl From<DnsRecordRow> for RecordResponse {
    fn from(row: DnsRecordRow) -> Self {
        Self {
            name: row.name,
            record_type: row.record_type,
            values: row.rdata.0,
            first_seen_at: row.first_seen_at.into(),
            checked_at: row.checked_at.into(),
            changed_at: ApiTime::opt(row.changed_at),
        }
    }
}

/// The DNS change object of the API.
#[derive(Debug, Serialize)]
struct ChangeResponse {
    id: i64,
    name: String,
    #[serde(rename = "type")]
    record_type: String,
    old_values: Vec<String>,
    new_values: Vec<String>,
    /// The values that came and the ones that went.
    added: Vec<String>,
    removed: Vec<String>,
    changed_at: ApiTime,
}

impl From<DnsChangeRow> for ChangeResponse {
    fn from(row: DnsChangeRow) -> Self {
        let (old, new) = (row.old_rdata.0, row.new_rdata.0);
        Self {
            id: row.id,
            name: row.name,
            record_type: row.record_type,
            added: new.iter().filter(|v| !old.contains(v)).cloned().collect(),
            removed: old.iter().filter(|v| !new.contains(v)).cloned().collect(),
            old_values: old,
            new_values: new,
            changed_at: row.changed_at.into(),
        }
    }
}

/// `GET /sites/{site_id}/dns`: the records the site has right now.
async fn records(
    State(state): State<AppState>,
    ApiPath(site_id): ApiPath<i64>,
    query: ListQuery,
) -> ApiResult<Json<Paginated<RecordResponse>>> {
    require_site(&state, site_id).await?;
    let (rows, total) =
        db::dns::list_records(&state.db, site_id, query.limit, query.offset).await?;
    let items = rows.into_iter().map(RecordResponse::from).collect();
    Ok(Json(query.envelope(items, total)))
}

/// `GET /sites/{site_id}/dns/changes`: what changed, newest first.
async fn changes(
    State(state): State<AppState>,
    ApiPath(site_id): ApiPath<i64>,
    query: ListQuery,
) -> ApiResult<Json<Paginated<ChangeResponse>>> {
    require_site(&state, site_id).await?;
    let filter = ChangeFilter {
        name: query.one("name").map(str::to_ascii_lowercase),
        record_type: query.one("type").map(str::to_owned),
    };
    let (rows, total) =
        db::dns::list_changes(&state.db, site_id, &filter, query.limit, query.offset).await?;
    let items = rows.into_iter().map(ChangeResponse::from).collect();
    Ok(Json(query.envelope(items, total)))
}

/// `POST /sites/{site_id}/dns/check`: looks the records up again now.
async fn check(
    State(state): State<AppState>,
    ApiPath(site_id): ApiPath<i64>,
) -> ApiResult<StatusCode> {
    let site = db::sites::get(&state.db, site_id)
        .await?
        .ok_or_else(|| site_not_found(site_id))?;
    if site.expect_noindex {
        return Err(ApiError::Conflict(
            "DNS records are not tracked for a development or staging site".to_owned(),
        ));
    }
    let mut conn = state.db.acquire().await?;
    db::dns::set_next_check(&mut conn, site_id, None).await?;
    state.dns.notify_one();
    Ok(StatusCode::ACCEPTED)
}
