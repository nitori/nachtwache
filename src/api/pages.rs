//! Page endpoints of a site. See `docs/api.md`.

use std::collections::BTreeMap;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;

use super::error::{ApiError, ApiResult};
use super::extract::ApiPath;
use super::pagination::{ListQuery, Paginated};
use super::sites::require_site;
use crate::app::AppState;
use crate::db;
use crate::db::pages::{FileFilter, PageFilter, PageOverviewRow, PageSort, StatusFilter};
use crate::issues::{Severity, kind};
use crate::page::{PageState, SourceKind};
use crate::time::ApiTime;

/// The tag of a page without an open error or warning.
const TAG_OK: &str = "ok";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/sites/{site_id}/tags", get(tags))
        .route("/sites/{site_id}/pages", get(list))
        .route("/sites/{site_id}/pages/rescan", post(rescan_listed))
        .route("/sites/{site_id}/pages/{page_id}", get(show))
        .route("/sites/{site_id}/pages/{page_id}/rescan", post(rescan))
}

// --- response types -------------------------------------------------------

/// The Page object of the API.
#[derive(Debug, Serialize)]
struct PageResponse {
    id: i64,
    site_id: i64,
    path: String,
    url: String,
    state: PageState,
    tags: Vec<String>,
    /// The open issues behind each tag; a page can have several of one kind.
    tag_counts: BTreeMap<String, i64>,
    status: Option<i64>,
    fetch_error: Option<String>,
    content_type: Option<String>,
    redirect_to: Option<String>,
    response_ms: Option<i64>,
    title: Option<String>,
    indexable: Option<bool>,
    in_sitemap: bool,
    always_scan: bool,
    source: Source,
    open_errors: i64,
    open_warnings: i64,
    discovered_at: ApiTime,
    last_scanned_at: Option<ApiTime>,
    /// `null` for a page that waits for nothing: the next crawl scans it.
    next_scan_at: Option<ApiTime>,
}

/// Where a page was found.
#[derive(Debug, Serialize)]
struct Source {
    kind: SourceKind,
    /// The page it was found on (`link`, `redirect`).
    #[serde(skip_serializing_if = "Option::is_none")]
    page_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    /// The sitemap it was listed in (`sitemap`).
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

/// The Page object with what only the detail view shows.
#[derive(Debug, Serialize)]
struct PageDetail {
    #[serde(flatten)]
    page: PageResponse,
    /// Number of pages found through this page.
    children_count: i64,
    ignored_issues: i64,
}

impl PageResponse {
    /// `fetching` says whether the crawler is requesting this page right now.
    fn new(row: &PageOverviewRow, fetching: bool) -> Self {
        let page = &row.page;

        // A scanned page without an open error or warning is `ok`; info tags
        // stay next to it.
        let mut tags = row.tags.0.clone();
        if page.is_ok() {
            tags.insert(0, TAG_OK.to_owned());
        }

        Self {
            id: page.id,
            site_id: page.site_id,
            path: page.path.clone(),
            url: format!("{}{}", row.origin, page.path),
            state: if fetching {
                PageState::Fetching
            } else {
                row.state
            },
            tags,
            tag_counts: row.tag_counts.0.clone(),
            status: page.status,
            fetch_error: page.fetch_error.clone(),
            content_type: page.content_type.clone(),
            redirect_to: page.redirect_to.clone(),
            response_ms: page.response_ms,
            title: page.title.clone(),
            indexable: page.indexable,
            in_sitemap: page.in_sitemap,
            always_scan: page.always_scan,
            source: Source {
                kind: page.source_kind,
                page_id: page.source_page_id,
                path: row.source_path.clone(),
                url: page.source_url.clone(),
            },
            open_errors: page.open_errors,
            open_warnings: page.open_warnings,
            discovered_at: page.discovered_at.into(),
            last_scanned_at: ApiTime::opt(page.last_scanned_at),
            // 0 marks an explicitly requested scan; it is due "now", not in 1970.
            next_scan_at: ApiTime::opt(page.next_scan_at.map(|at| at.max(page.discovered_at))),
        }
    }
}

/// A tag with the number of pages that carry it.
#[derive(Debug, Serialize)]
struct TagResponse {
    tag: String,
    /// `null` for `ok`.
    severity: Option<Severity>,
    pages: i64,
}

// --- query parsing --------------------------------------------------------

fn parse_sort(value: Option<&str>) -> ApiResult<PageSort> {
    match value {
        None | Some("path") => Ok(PageSort::Path),
        Some("-open_errors") => Ok(PageSort::OpenErrorsDesc),
        Some("-last_scanned_at") => Ok(PageSort::LastScannedDesc),
        Some("next_scan_at") => Ok(PageSort::NextScan),
        Some(_) => Err(ApiError::field(
            "sort",
            "must be one of `path`, `-open_errors`, `-last_scanned_at`, `next_scan_at`",
        )),
    }
}

/// `404` is one status, `4xx` a class.
fn parse_status(value: Option<&str>) -> ApiResult<Option<StatusFilter>> {
    let Some(value) = value else { return Ok(None) };
    let invalid = || {
        ApiError::field(
            "status",
            "must be a status code like `404` or a class like `4xx`",
        )
    };

    if let Some(class) = value.strip_suffix("xx") {
        return match class.parse::<i64>() {
            Ok(class @ 1..=5) => Ok(Some(StatusFilter::Class(class))),
            _ => Err(invalid()),
        };
    }
    match value.parse::<i64>() {
        Ok(code @ 100..=599) => Ok(Some(StatusFilter::Exact(code))),
        _ => Err(invalid()),
    }
}

pub(super) fn parse_id(name: &str, value: Option<&str>) -> ApiResult<Option<i64>> {
    value
        .map(|v| {
            v.parse()
                .map_err(|_| ApiError::field(name, "must be a whole number"))
        })
        .transpose()
}

// --- helpers --------------------------------------------------------------

fn page_not_found(site_id: i64, page_id: i64) -> ApiError {
    ApiError::not_found(format_args!("page {page_id} of site {site_id}"))
}

async fn load_page(state: &AppState, site_id: i64, page_id: i64) -> ApiResult<PageDetail> {
    require_site(state, site_id).await?;
    let row = db::pages::get_overview(&state.db, site_id, page_id)
        .await?
        .ok_or_else(|| page_not_found(site_id, page_id))?;
    let fetching = state
        .crawler
        .current_page(site_id)
        .is_some_and(|current| current.page_id == page_id);
    Ok(PageDetail {
        page: PageResponse::new(&row, fetching),
        children_count: row.children_count,
        ignored_issues: row.ignored_issues,
    })
}

// --- handlers -------------------------------------------------------------

/// `GET /sites/{site_id}/tags`: the tags of the site's pages, `ok` first,
/// then the most serious.
async fn tags(
    State(state): State<AppState>,
    ApiPath(site_id): ApiPath<i64>,
    query: ListQuery,
) -> ApiResult<Json<Paginated<TagResponse>>> {
    require_site(&state, site_id).await?;

    let mut tags = vec![TagResponse {
        tag: TAG_OK.to_owned(),
        severity: None,
        pages: db::issues::ok_page_count(&state.db, site_id).await?,
    }];
    tags.extend(
        db::issues::tag_counts(&state.db, site_id)
            .await?
            .into_iter()
            .map(|count| TagResponse {
                tag: count.tag,
                severity: Some(count.severity),
                pages: count.pages,
            }),
    );

    // At most one entry per kind of issue: short enough to page in memory.
    let total = tags.len() as i64;
    let items = tags
        .into_iter()
        .skip(usize::try_from(query.offset).unwrap_or(usize::MAX))
        .take(usize::try_from(query.limit).unwrap_or(0))
        .collect();
    Ok(Json(query.envelope(items, total)))
}

/// `GET /sites/{site_id}/pages`
async fn list(
    State(state): State<AppState>,
    ApiPath(site_id): ApiPath<i64>,
    query: ListQuery,
) -> ApiResult<Json<Paginated<PageResponse>>> {
    require_site(&state, site_id).await?;

    let fetching = state.crawler.fetching_page_ids();
    let filter = page_filter(&query, fetching.clone())?;

    let (rows, total) =
        db::pages::list_overview(&state.db, site_id, &filter, query.limit, query.offset).await?;
    let items = rows
        .iter()
        .map(|row| PageResponse::new(row, fetching.contains(&row.page.id)))
        .collect();
    Ok(Json(query.envelope(items, total)))
}

/// The filters of the page list, as the query names them. `fetching` are the
/// ids of the pages being fetched right now.
fn page_filter(query: &ListQuery, fetching: Vec<i64>) -> ApiResult<PageFilter> {
    let tags: Vec<String> = query.all("tag").into_iter().map(str::to_owned).collect();
    Ok(PageFilter {
        has_issues: query.bool("has_issues")?,
        files: parse_files(query.one("files"), &tags)?,
        tags,
        severities: query.parsed_all("severity")?,
        states: query.parsed_all("state")?,
        fetching,
        status: parse_status(query.one("status"))?,
        in_sitemap: query.bool("in_sitemap")?,
        source_page_id: parse_id("source_page_id", query.one("source_page_id"))?,
        search: query.one("q").map(str::to_owned),
        sort: parse_sort(query.one("sort"))?,
    })
}

/// How many pages a rescan was requested for.
#[derive(Debug, Serialize)]
struct RescanListed {
    pages: u64,
}

/// `POST /sites/{site_id}/pages/rescan`: scan the pages next that the list
/// shows for the same filters, on all of its pages.
async fn rescan_listed(
    State(state): State<AppState>,
    ApiPath(site_id): ApiPath<i64>,
    query: ListQuery,
) -> ApiResult<(StatusCode, Json<RescanListed>)> {
    require_site(&state, site_id).await?;
    let filter = page_filter(&query, state.crawler.fetching_page_ids())?;
    let pages = db::pages::request_scan_of(&state.db, site_id, &filter).await?;
    state.crawler.wake();
    Ok((StatusCode::ACCEPTED, Json(RescanListed { pages })))
}

/// Linked files (PDFs, downloads) are left out of the list unless asked for:
/// with `files=true` or `files=only`, or by filtering for their tag.
fn parse_files(value: Option<&str>, tags: &[String]) -> ApiResult<FileFilter> {
    match value {
        None if tags.iter().any(|tag| tag == kind::NOT_HTML) => Ok(FileFilter::Include),
        None | Some("false") => Ok(FileFilter::Hide),
        Some("true") => Ok(FileFilter::Include),
        Some("only") => Ok(FileFilter::Only),
        Some(_) => Err(ApiError::field(
            "files",
            "must be `true`, `false` or `only`",
        )),
    }
}

/// `GET /sites/{site_id}/pages/{page_id}`
async fn show(
    State(state): State<AppState>,
    ApiPath((site_id, page_id)): ApiPath<(i64, i64)>,
) -> ApiResult<Json<PageDetail>> {
    Ok(Json(load_page(&state, site_id, page_id).await?))
}

/// `POST /sites/{site_id}/pages/{page_id}/rescan`: scan this page next.
async fn rescan(
    State(state): State<AppState>,
    ApiPath((site_id, page_id)): ApiPath<(i64, i64)>,
) -> ApiResult<(StatusCode, Json<PageDetail>)> {
    require_site(&state, site_id).await?;
    if !db::pages::request_scan(&state.db, site_id, page_id).await? {
        return Err(page_not_found(site_id, page_id));
    }
    state.crawler.wake();
    Ok((
        StatusCode::ACCEPTED,
        Json(load_page(&state, site_id, page_id).await?),
    ))
}
