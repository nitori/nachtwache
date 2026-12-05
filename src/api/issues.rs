//! Issue lists, for one site and across all sites. See `docs/api.md`.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use serde_json::Value;

use super::error::{ApiError, ApiResult};
use super::extract::ApiPath;
use super::pages::parse_id;
use super::pagination::{ListQuery, Paginated};
use super::sites::require_site;
use crate::app::AppState;
use crate::db;
use crate::db::issues::{
    IgnoredFilter, IssueFilter, IssueOverviewRow, IssueSort, LevelFilter, StateFilter,
};
use crate::issues::{Severity, kind};
use crate::time::{self, ApiTime, UnixSeconds};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/kinds", get(kinds))
        .route("/issues", get(list_all))
        .route("/sites/{site_id}/issues", get(list_of_site))
}

// --- response types -------------------------------------------------------

/// The Issue object of the API.
#[derive(Debug, Serialize)]
struct IssueResponse {
    id: i64,
    site_id: i64,
    /// `null` for an issue about the site as a whole.
    page: Option<PageRef>,
    kind: String,
    severity: Severity,
    message: String,
    details: Value,
    first_seen_at: ApiTime,
    last_seen_at: ApiTime,
    resolved_at: Option<ApiTime>,
    ignored: bool,
    ignore_rule_id: Option<i64>,
}

/// The page that carries an issue.
#[derive(Debug, Serialize)]
struct PageRef {
    id: i64,
    path: String,
    url: String,
}

impl From<IssueOverviewRow> for IssueResponse {
    fn from(row: IssueOverviewRow) -> Self {
        let issue = row.issue;
        let page = match (issue.page_id, row.page_path) {
            (Some(id), Some(path)) => Some(PageRef {
                id,
                url: format!("{}{}", row.origin, path),
                path,
            }),
            _ => None,
        };
        Self {
            id: issue.id,
            site_id: issue.site_id,
            page,
            kind: issue.kind,
            severity: issue.severity,
            message: issue.message,
            details: issue.details.0,
            first_seen_at: issue.first_seen_at.into(),
            last_seen_at: issue.last_seen_at.into(),
            resolved_at: ApiTime::opt(issue.resolved_at),
            ignored: issue.ignored,
            ignore_rule_id: issue.ignore_rule_id,
        }
    }
}

// --- query parsing --------------------------------------------------------

fn parse_state(value: Option<&str>) -> ApiResult<StateFilter> {
    match value {
        None | Some("open") => Ok(StateFilter::Open),
        Some("resolved") => Ok(StateFilter::Resolved),
        Some("all") => Ok(StateFilter::All),
        Some(_) => Err(ApiError::field(
            "state",
            "must be one of `open`, `resolved`, `all`",
        )),
    }
}

fn parse_ignored(value: Option<&str>) -> ApiResult<IgnoredFilter> {
    match value {
        None | Some("false") => Ok(IgnoredFilter::Hide),
        Some("true") => Ok(IgnoredFilter::Only),
        Some("all") => Ok(IgnoredFilter::All),
        Some(_) => Err(ApiError::field(
            "ignored",
            "must be one of `false`, `true`, `all`",
        )),
    }
}

fn parse_scope(value: Option<&str>) -> ApiResult<Option<LevelFilter>> {
    match value {
        None => Ok(None),
        Some("site") => Ok(Some(LevelFilter::Site)),
        Some("page") => Ok(Some(LevelFilter::Page)),
        Some(_) => Err(ApiError::field("scope", "must be `site` or `page`")),
    }
}

fn parse_sort(value: Option<&str>) -> ApiResult<IssueSort> {
    match value {
        None | Some("-first_seen_at") => Ok(IssueSort::FirstSeenDesc),
        Some("-last_seen_at") => Ok(IssueSort::LastSeenDesc),
        Some("severity") => Ok(IssueSort::Severity),
        Some(_) => Err(ApiError::field(
            "sort",
            "must be one of `-first_seen_at`, `-last_seen_at`, `severity`",
        )),
    }
}

fn parse_since(value: Option<&str>) -> ApiResult<Option<UnixSeconds>> {
    value
        .map(|value| {
            time::parse_rfc3339(value).ok_or_else(|| {
                ApiError::field("since", "must be a time like `2026-12-04T00:00:00Z`")
            })
        })
        .transpose()
}

/// The filter the query asks for. `site_id` is fixed by the path, or taken
/// from the query for the list across all sites.
fn parse_filter(query: &ListQuery, site_id: Option<i64>) -> ApiResult<IssueFilter> {
    let mut severities: Vec<Severity> = query.parsed_all("severity")?;
    if severities.is_empty() {
        // Info issues are tags, not problems: only listed when asked for.
        severities = vec![Severity::Error, Severity::Warning];
    }
    Ok(IssueFilter {
        site_id,
        state: parse_state(query.one("state"))?,
        severities,
        kind: query.one("kind").map(str::to_owned),
        page_id: parse_id("page_id", query.one("page_id"))?,
        level: parse_scope(query.one("scope"))?,
        ignored: parse_ignored(query.one("ignored"))?,
        since: parse_since(query.one("since"))?,
        sort: parse_sort(query.one("sort"))?,
    })
}

async fn list(
    state: &AppState,
    query: &ListQuery,
    filter: &IssueFilter,
) -> ApiResult<Json<Paginated<IssueResponse>>> {
    let (rows, total) =
        db::issues::list_overview(&state.db, filter, query.limit, query.offset).await?;
    let items = rows.into_iter().map(IssueResponse::from).collect();
    Ok(Json(query.envelope(items, total)))
}

// --- handlers -------------------------------------------------------------

/// A kind of issue and what it can be about.
#[derive(Debug, Serialize)]
struct KindResponse {
    kind: &'static str,
    /// `page`: found on pages, can be ignored by rule. `site`: about the site
    /// as a whole.
    scope: &'static str,
}

/// `GET /kinds`: every kind of issue there is, for forms and filters.
async fn kinds(query: ListQuery) -> Json<Paginated<KindResponse>> {
    let all = kind::PAGE_KINDS
        .into_iter()
        .map(|kind| KindResponse {
            kind,
            scope: "page",
        })
        .chain(kind::SITE_KINDS.into_iter().map(|kind| KindResponse {
            kind,
            scope: "site",
        }));
    let total = (kind::PAGE_KINDS.len() + kind::SITE_KINDS.len()) as i64;
    let items = all
        .skip(usize::try_from(query.offset).unwrap_or(usize::MAX))
        .take(usize::try_from(query.limit).unwrap_or(0))
        .collect();
    Json(query.envelope(items, total))
}

/// `GET /issues`: the issues of all sites.
async fn list_all(
    State(state): State<AppState>,
    query: ListQuery,
) -> ApiResult<Json<Paginated<IssueResponse>>> {
    let site_id = parse_id("site_id", query.one("site_id"))?;
    let filter = parse_filter(&query, site_id)?;
    list(&state, &query, &filter).await
}

/// `GET /sites/{site_id}/issues`
async fn list_of_site(
    State(state): State<AppState>,
    ApiPath(site_id): ApiPath<i64>,
    query: ListQuery,
) -> ApiResult<Json<Paginated<IssueResponse>>> {
    require_site(&state, site_id).await?;
    let filter = parse_filter(&query, Some(site_id))?;
    list(&state, &query, &filter).await
}
