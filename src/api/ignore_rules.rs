//! Ignore rules of a site, and the shortcut that makes one from an issue.
//! See `docs/api.md`.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use super::error::{ApiError, ApiResult};
use super::extract::{ApiJson, ApiPath, OptionalJson};
use super::pagination::{ListQuery, Paginated};
use super::sites::require_site;
use crate::app::AppState;
use crate::db;
use crate::db::ignore_rules::{IgnoreRuleOverviewRow, NewIgnoreRule};
use crate::issues::{ignore, sync};
use crate::site::FieldErrors;
use crate::time::{self, ApiTime};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/sites/{site_id}/ignore-rules", get(list).post(create))
        .route("/sites/{site_id}/ignore-rules/{rule_id}", delete(remove))
        .route(
            "/sites/{site_id}/issues/{issue_id}/ignore",
            post(ignore_issue),
        )
}

// --- request and response types -------------------------------------------

/// The Ignore rule object of the API.
#[derive(Debug, Serialize)]
struct RuleResponse {
    id: i64,
    site_id: i64,
    kind: String,
    path: Option<String>,
    path_pattern: Option<String>,
    fingerprint: Option<String>,
    note: String,
    /// Open issues the rule silences right now.
    matching_issues: i64,
    created_at: ApiTime,
}

impl From<IgnoreRuleOverviewRow> for RuleResponse {
    fn from(row: IgnoreRuleOverviewRow) -> Self {
        let rule = row.rule;
        Self {
            id: rule.id,
            site_id: rule.site_id,
            kind: rule.kind,
            path: rule.path,
            path_pattern: rule.path_pattern,
            fingerprint: rule.fingerprint,
            note: rule.note,
            matching_issues: row.matching_issues,
            created_at: rule.created_at.into(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRule {
    kind: String,
    path: Option<String>,
    path_pattern: Option<String>,
    fingerprint: Option<String>,
    #[serde(default)]
    note: String,
}

/// How much the rule made from an issue covers.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum IgnoreScope {
    /// Every issue of this kind on the page.
    #[default]
    Page,
    /// Only this occurrence.
    Issue,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct IgnoreIssue {
    #[serde(default)]
    scope: IgnoreScope,
    #[serde(default)]
    note: String,
}

// --- helpers --------------------------------------------------------------

/// Stores a rule, applies it to the open issues at once and returns it.
async fn add_rule(
    state: &AppState,
    site_id: i64,
    rule: &NewIgnoreRule<'_>,
) -> ApiResult<RuleResponse> {
    let mut tx = state.db.begin().await?;
    let id = db::ignore_rules::insert(&mut tx, site_id, rule, time::now()).await?;
    sync::reapply_rules(&mut tx, site_id).await?;
    tx.commit().await?;

    let row = db::ignore_rules::get_overview(&state.db, site_id, id)
        .await?
        .ok_or_else(|| ApiError::not_found(format_args!("ignore rule {id}")))?;
    Ok(row.into())
}

// --- handlers -------------------------------------------------------------

/// `GET /sites/{site_id}/ignore-rules`
async fn list(
    State(state): State<AppState>,
    ApiPath(site_id): ApiPath<i64>,
    query: ListQuery,
) -> ApiResult<Json<Paginated<RuleResponse>>> {
    require_site(&state, site_id).await?;
    let (rows, total) = db::ignore_rules::list_overview(
        &state.db,
        site_id,
        query.one("kind"),
        query.limit,
        query.offset,
    )
    .await?;
    let items = rows.into_iter().map(RuleResponse::from).collect();
    Ok(Json(query.envelope(items, total)))
}

/// `POST /sites/{site_id}/ignore-rules`
async fn create(
    State(state): State<AppState>,
    ApiPath(site_id): ApiPath<i64>,
    ApiJson(body): ApiJson<CreateRule>,
) -> ApiResult<(StatusCode, Json<RuleResponse>)> {
    require_site(&state, site_id).await?;

    let mut errors = FieldErrors::new();
    ignore::validate(
        &body.kind,
        body.path.as_deref(),
        body.path_pattern.as_deref(),
        &mut errors,
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let rule = NewIgnoreRule {
        kind: &body.kind,
        path: body.path.as_deref(),
        path_pattern: body.path_pattern.as_deref(),
        fingerprint: body.fingerprint.as_deref(),
        note: body.note.trim(),
    };
    Ok((
        StatusCode::CREATED,
        Json(add_rule(&state, site_id, &rule).await?),
    ))
}

/// `DELETE /sites/{site_id}/ignore-rules/{rule_id}`: the issues it silenced
/// count again at once.
async fn remove(
    State(state): State<AppState>,
    ApiPath((site_id, rule_id)): ApiPath<(i64, i64)>,
) -> ApiResult<StatusCode> {
    let mut tx = state.db.begin().await?;
    if !db::ignore_rules::delete(&mut tx, site_id, rule_id).await? {
        return Err(ApiError::not_found(format_args!(
            "ignore rule {rule_id} of site {site_id}"
        )));
    }
    sync::reapply_rules(&mut tx, site_id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /sites/{site_id}/issues/{issue_id}/ignore`: makes the rule that
/// silences this issue.
async fn ignore_issue(
    State(state): State<AppState>,
    ApiPath((site_id, issue_id)): ApiPath<(i64, i64)>,
    OptionalJson(body): OptionalJson<IgnoreIssue>,
) -> ApiResult<(StatusCode, Json<RuleResponse>)> {
    require_site(&state, site_id).await?;
    let row = db::issues::get_overview(&state.db, site_id, issue_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format_args!("issue {issue_id} of site {site_id}")))?;
    let Some(path) = row.page_path.as_deref() else {
        return Err(ApiError::Conflict(
            "an issue about the site as a whole cannot be ignored; \
             use the site's `disabled_checks` instead"
                .to_owned(),
        ));
    };

    let rule = NewIgnoreRule {
        kind: &row.issue.kind,
        path: Some(path),
        path_pattern: None,
        fingerprint: (body.scope == IgnoreScope::Issue).then_some(row.issue.fingerprint.as_str()),
        note: body.note.trim(),
    };
    Ok((
        StatusCode::CREATED,
        Json(add_rule(&state, site_id, &rule).await?),
    ))
}
