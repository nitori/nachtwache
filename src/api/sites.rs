//! Site endpoints: CRUD and crawl control. See `docs/api.md`.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use super::error::{ApiError, ApiResult};
use super::extract::{ApiJson, ApiPath, OptionalJson};
use super::pagination::{ListQuery, Paginated};
use crate::app::AppState;
use crate::crawl::{self, throttle};
use crate::db;
use crate::db::sites::{SiteFilter, SiteOverviewRow, SiteSort, SiteValues};
use crate::origin::Origin;
use crate::site::{FieldErrors, SiteSettings, SiteState, normalize_always_scan};
use crate::time::{self, ApiTime, UnixSeconds};

const MAX_NAME_LENGTH: usize = 200;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/sites", get(list).post(create))
        .route("/sites/{site_id}", get(show).patch(update).delete(remove))
        .route("/sites/{site_id}/start", post(start))
        .route("/sites/{site_id}/stop", post(stop))
        .route("/sites/{site_id}/rescan", post(rescan))
}

// --- response types -------------------------------------------------------

/// The Site object of the API.
#[derive(Debug, Serialize)]
struct SiteResponse {
    id: i64,
    origin: String,
    name: String,
    state: SiteState,
    expect_noindex: bool,
    always_scan: Vec<String>,
    settings: SiteSettings,
    crawl: CrawlInfo,
    issues: IssueCounts,
    created_at: ApiTime,
    updated_at: ApiTime,
}

#[derive(Debug, Serialize)]
struct CrawlInfo {
    /// Pages of the site, without the linked files.
    pages_total: i64,
    /// Links to files that are not HTML (PDFs, downloads). They are checked
    /// for being reachable but are not listed as pages.
    files: i64,
    pages_queued: i64,
    /// Queued pages that were never scanned.
    pages_new: i64,
    pages_retrying: i64,
    /// Path of the page being fetched right now. Set by the crawler.
    current_page: Option<String>,
    last_scan_at: Option<ApiTime>,
    /// When the current crawl began, or the last one if none is running.
    started_at: Option<ApiTime>,
    /// When it ended; `null` while it runs.
    finished_at: Option<ApiTime>,
    /// When the next crawl begins; `null` while one runs or the site is stopped.
    next_crawl_at: Option<ApiTime>,
    /// How long the last finished crawl took, in seconds, and how many pages
    /// and files it left.
    last_duration_s: Option<i64>,
    last_pages: Option<i64>,
    /// The pages per minute the site is crawled at right now: the rate from
    /// its settings, or less while it is slowed down.
    pages_per_minute: f64,
    throttled_until: Option<ApiTime>,
}

#[derive(Debug, Serialize)]
struct IssueCounts {
    errors: i64,
    warnings: i64,
    pages_with_issues: i64,
}

impl SiteResponse {
    fn new(
        row: SiteOverviewRow,
        always_scan: Vec<String>,
        current_page: Option<String>,
        crawl_every_s: i64,
        now: UnixSeconds,
    ) -> Self {
        let site = &row.site;
        let settings = site.settings();
        let pages_per_minute =
            throttle::effective_rate(settings.pages_per_minute, site.throttle_factor);
        Self {
            id: site.id,
            origin: site.origin.clone(),
            name: site.name.clone(),
            state: row.state,
            expect_noindex: site.expect_noindex,
            always_scan,
            settings,
            crawl: CrawlInfo {
                pages_total: row.pages_total - row.pages_files,
                files: row.pages_files,
                pages_queued: row.pages_queued,
                pages_new: row.pages_new,
                pages_retrying: row.pages_retrying,
                current_page,
                last_scan_at: ApiTime::opt(row.last_scan_at),
                started_at: ApiTime::opt(site.crawl_started_at),
                finished_at: ApiTime::opt(site.crawl_finished_at),
                next_crawl_at: ApiTime::opt(
                    site.next_crawl_at(crawl_every_s, now)
                        .filter(|_| !site.stopped),
                ),
                last_duration_s: site.last_crawl_s,
                last_pages: site.last_crawl_pages,
                pages_per_minute,
                throttled_until: ApiTime::opt(site.backoff_until.filter(|until| *until > now)),
            },
            issues: IssueCounts {
                errors: row.open_errors,
                warnings: row.open_warnings,
                pages_with_issues: row.pages_with_issues,
            },
            created_at: site.created_at.into(),
            updated_at: site.updated_at.into(),
        }
    }
}

// --- request types --------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateSite {
    /// Any URL of the site; it is reduced to its origin.
    url: String,
    name: Option<String>,
    expect_noindex: Option<bool>,
    always_scan: Option<Vec<String>>,
    settings: Option<SettingsPatch>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateSite {
    name: Option<String>,
    expect_noindex: Option<bool>,
    always_scan: Option<Vec<String>>,
    settings: Option<SettingsPatch>,
}

/// Settings in which every key is optional; given keys replace the stored ones.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsPatch {
    pages_per_minute: Option<i64>,
    max_pages: Option<i64>,
    exclude_patterns: Option<Vec<String>>,
    ignore_query_params: Option<Vec<String>>,
    canonical_ignore_params: Option<Vec<String>>,
    pagination_selectors: Option<Vec<String>>,
    error_patterns: Option<Vec<String>>,
    disabled_checks: Option<Vec<String>>,
    notify_emails: Option<Vec<String>>,
}

impl SettingsPatch {
    fn apply(self, settings: &mut SiteSettings) {
        fn set<T>(target: &mut T, value: Option<T>) {
            if let Some(value) = value {
                *target = value;
            }
        }
        set(&mut settings.pages_per_minute, self.pages_per_minute);
        set(&mut settings.max_pages, self.max_pages);
        set(&mut settings.exclude_patterns, self.exclude_patterns);
        set(&mut settings.ignore_query_params, self.ignore_query_params);
        set(
            &mut settings.canonical_ignore_params,
            self.canonical_ignore_params,
        );
        set(
            &mut settings.pagination_selectors,
            self.pagination_selectors,
        );
        set(&mut settings.error_patterns, self.error_patterns);
        set(&mut settings.disabled_checks, self.disabled_checks);
        set(&mut settings.notify_emails, self.notify_emails);
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RescanOptions {
    /// Delete all pages and issues first and discover the site from scratch.
    #[serde(default)]
    forget_pages: bool,
}

// --- validation -----------------------------------------------------------

fn validate_name(name: &str, errors: &mut FieldErrors) -> String {
    let name = name.trim();
    if name.is_empty() {
        errors.insert("name".into(), "must not be empty".into());
    } else if name.chars().count() > MAX_NAME_LENGTH {
        errors.insert(
            "name".into(),
            format!("must not be longer than {MAX_NAME_LENGTH} characters"),
        );
    }
    name.to_owned()
}

fn validate_always_scan(paths: &[String], errors: &mut FieldErrors) -> Vec<String> {
    normalize_always_scan(paths).unwrap_or_else(|problem| {
        errors.insert("always_scan".into(), problem);
        Vec::new()
    })
}

fn fail_if_invalid(errors: FieldErrors) -> ApiResult<()> {
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(errors))
    }
}

// --- helpers --------------------------------------------------------------

pub(super) fn site_not_found(id: i64) -> ApiError {
    ApiError::not_found(format_args!("site {id}"))
}

/// Fails with 404 if the site does not exist.
pub(super) async fn require_site(state: &AppState, site_id: i64) -> ApiResult<()> {
    match db::sites::get(&state.db, site_id).await? {
        Some(_) => Ok(()),
        None => Err(site_not_found(site_id)),
    }
}

/// Loads the Site object, or fails with 404.
async fn load_site(state: &AppState, id: i64) -> ApiResult<SiteResponse> {
    let row = db::sites::get_overview(&state.db, id)
        .await?
        .ok_or_else(|| site_not_found(id))?;
    let always_scan = db::pages::always_scan_paths(&state.db, &[id])
        .await?
        .remove(&id)
        .unwrap_or_default();
    let current_page = state.crawler.current_page(id).map(|page| page.path);
    Ok(SiteResponse::new(
        row,
        always_scan,
        current_page,
        state.config.rescan_after_h * 3600,
        time::now(),
    ))
}

fn parse_sort(value: Option<&str>) -> ApiResult<SiteSort> {
    match value {
        None | Some("name") => Ok(SiteSort::Name),
        Some("-errors") => Ok(SiteSort::ErrorsDesc),
        Some("-last_scan_at") => Ok(SiteSort::LastScanDesc),
        Some(_) => Err(ApiError::field(
            "sort",
            "must be one of `name`, `-errors`, `-last_scan_at`",
        )),
    }
}

// --- handlers -------------------------------------------------------------

/// `GET /sites`
async fn list(
    State(state): State<AppState>,
    query: ListQuery,
) -> ApiResult<Json<Paginated<SiteResponse>>> {
    let filter = SiteFilter {
        states: query.parsed_all("state")?,
        has_issues: query.bool("has_issues")?,
        search: query.one("q").map(str::to_owned),
        sort: parse_sort(query.one("sort"))?,
    };

    let (rows, total) =
        db::sites::list_overview(&state.db, &filter, query.limit, query.offset).await?;
    let ids: Vec<i64> = rows.iter().map(|row| row.site.id).collect();
    let mut always_scan = db::pages::always_scan_paths(&state.db, &ids).await?;

    let now = time::now();
    let crawl_every_s = state.config.rescan_after_h * 3600;
    let items = rows
        .into_iter()
        .map(|row| {
            let paths = always_scan.remove(&row.site.id).unwrap_or_default();
            let current_page = state
                .crawler
                .current_page(row.site.id)
                .map(|page| page.path);
            SiteResponse::new(row, paths, current_page, crawl_every_s, now)
        })
        .collect();
    Ok(Json(query.envelope(items, total)))
}

/// `POST /sites`
async fn create(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<CreateSite>,
) -> ApiResult<(StatusCode, Json<SiteResponse>)> {
    let mut errors = FieldErrors::new();

    let origin = Origin::parse(&body.url)
        .map_err(|err| errors.insert("url".into(), err.to_string()))
        .ok();
    let name = match (&body.name, &origin) {
        (Some(name), _) => validate_name(name, &mut errors),
        (None, Some(origin)) => origin.host().to_owned(),
        (None, None) => String::new(),
    };
    let always_scan = match &body.always_scan {
        Some(paths) => validate_always_scan(paths, &mut errors),
        None => vec!["/".to_owned()],
    };
    let mut settings = SiteSettings::default();
    body.settings.unwrap_or_default().apply(&mut settings);
    settings.validate(&mut errors);

    fail_if_invalid(errors)?;
    let origin = origin.expect("an invalid URL is a validation error");

    let now = time::now();
    let values = SiteValues {
        name: &name,
        expect_noindex: body.expect_noindex.unwrap_or(false),
        settings: &settings,
    };

    let mut tx = state.db.begin().await?;
    let id = match db::sites::insert(&mut tx, origin.as_str(), &values, now).await {
        Ok(id) => id,
        Err(err) if db::is_unique_violation(&err) => {
            return Err(ApiError::Conflict(format!(
                "a site with the origin {origin} already exists"
            )));
        }
        Err(err) => return Err(err.into()),
    };
    db::pages::set_always_scan(&mut tx, id, &always_scan, now).await?;
    tx.commit().await?;
    state.crawler.wake();
    // Its DNS records are looked up at once, too.
    state.dns.notify_one();

    Ok((StatusCode::CREATED, Json(load_site(&state, id).await?)))
}

/// `GET /sites/{site_id}`
async fn show(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<Json<SiteResponse>> {
    Ok(Json(load_site(&state, id).await?))
}

/// `PATCH /sites/{site_id}`
async fn update(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<UpdateSite>,
) -> ApiResult<Json<SiteResponse>> {
    let current = db::sites::get_overview(&state.db, id)
        .await?
        .ok_or_else(|| site_not_found(id))?
        .site;

    let mut errors = FieldErrors::new();
    let name = match &body.name {
        Some(name) => validate_name(name, &mut errors),
        None => current.name.clone(),
    };
    let always_scan = body
        .always_scan
        .as_deref()
        .map(|paths| validate_always_scan(paths, &mut errors));
    let mut settings = current.settings();
    body.settings.unwrap_or_default().apply(&mut settings);
    settings.validate(&mut errors);
    fail_if_invalid(errors)?;

    let now = time::now();
    let values = SiteValues {
        name: &name,
        expect_noindex: body.expect_noindex.unwrap_or(current.expect_noindex),
        settings: &settings,
    };

    let mut tx = state.db.begin().await?;
    if !db::sites::update(&mut tx, id, &values, now).await? {
        return Err(site_not_found(id));
    }
    if let Some(paths) = &always_scan {
        db::pages::set_always_scan(&mut tx, id, paths, now).await?;
    }
    tx.commit().await?;
    state.crawler.wake();

    Ok(Json(load_site(&state, id).await?))
}

/// `DELETE /sites/{site_id}`
async fn remove(State(state): State<AppState>, ApiPath(id): ApiPath<i64>) -> ApiResult<StatusCode> {
    if db::sites::delete(&state.db, id).await? {
        state.crawler.wake();
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(site_not_found(id))
    }
}

/// `POST /sites/{site_id}/start`: lifts `stopped`; a no-op for a site that isn't stopped.
async fn start(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<Json<SiteResponse>> {
    let site = load_site(&state, id).await?;
    if site.state != SiteState::Stopped {
        return Ok(Json(site));
    }

    let mut conn = state.db.acquire().await?;
    db::sites::set_stopped(&mut conn, id, false, time::now()).await?;
    drop(conn);
    state.crawler.wake();
    Ok(Json(load_site(&state, id).await?))
}

/// `POST /sites/{site_id}/stop`
async fn stop(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<Json<SiteResponse>> {
    let mut conn = state.db.acquire().await?;
    if !db::sites::set_stopped(&mut conn, id, true, time::now()).await? {
        return Err(site_not_found(id));
    }
    drop(conn);
    state.crawler.wake();
    Ok(Json(load_site(&state, id).await?))
}

/// `POST /sites/{site_id}/rescan`: begins a new crawl now; optionally forgets all pages first.
async fn rescan(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    OptionalJson(options): OptionalJson<RescanOptions>,
) -> ApiResult<Json<SiteResponse>> {
    let now = time::now();
    let mut tx = state.db.begin().await?;

    if !db::sites::reset_crawl(&mut tx, id, now).await? {
        return Err(site_not_found(id));
    }
    if options.forget_pages {
        let seeds = db::pages::always_scan_paths(&state.db, &[id])
            .await?
            .remove(&id)
            .unwrap_or_default();
        db::pages::delete_all(&mut tx, id).await?;
        db::pages::set_always_scan(&mut tx, id, &seeds, now).await?;
    }
    crawl::begin(&mut tx, id, now).await?;
    tx.commit().await?;
    state.crawler.wake();

    Ok(Json(load_site(&state, id).await?))
}
