//! Queries on `sites` and the `site_overview` view.

use sqlx::types::Json;
use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection, SqlitePool};

use super::escape_like;
use crate::crawl::throttle::Pace;
use crate::site::{SiteSettings, SiteState};
use crate::time::UnixSeconds;

/// A row of `sites`.
#[derive(Debug, Clone, FromRow)]
pub struct SiteRow {
    pub id: i64,
    pub origin: String,
    pub name: String,
    pub expect_noindex: bool,
    pub stopped: bool,

    pub pages_per_minute: i64,
    pub max_pages: i64,
    pub exclude_patterns: Json<Vec<String>>,
    pub ignore_query_params: Json<Vec<String>>,
    pub canonical_ignore_params: Json<Vec<String>>,
    pub pagination_selectors: Json<Vec<String>>,
    pub error_patterns: Json<Vec<String>>,
    pub disabled_checks: Json<Vec<String>>,
    pub notify_emails: Json<Vec<String>>,

    pub throttle_factor: i64,
    pub backoff_until: Option<UnixSeconds>,
    pub fault_streak: i64,
    pub clean_streak: i64,
    pub last_request_at: Option<UnixSeconds>,
    /// When the sitemaps were read in the current crawl; `None` if not yet.
    pub sitemap_checked_at: Option<UnixSeconds>,

    /// Number of the current (or last) crawl; 0 before the first.
    pub crawl_seq: i64,
    pub crawl_started_at: Option<UnixSeconds>,
    /// `None` while the crawl runs.
    pub crawl_finished_at: Option<UnixSeconds>,
    /// How long the last finished crawl took, in seconds.
    pub last_crawl_s: Option<i64>,
    /// How many pages and files the last finished crawl left.
    pub last_crawl_pages: Option<i64>,

    pub created_at: UnixSeconds,
    pub updated_at: UnixSeconds,
}

impl SiteRow {
    /// The crawl pace of the site.
    pub fn pace(&self) -> Pace {
        Pace {
            throttle_factor: self.throttle_factor,
            fault_streak: self.fault_streak,
            clean_streak: self.clean_streak,
            backoff_until: self.backoff_until,
        }
    }

    /// Whether a crawl is running: one has started and has not ended.
    pub fn crawl_running(&self) -> bool {
        self.crawl_started_at.is_some() && self.crawl_finished_at.is_none()
    }

    /// When the next crawl begins: `every_s` after the last one began, or
    /// now if there was none. `None` while a crawl runs.
    pub fn next_crawl_at(&self, every_s: i64, now: UnixSeconds) -> Option<UnixSeconds> {
        match (self.crawl_started_at, self.crawl_finished_at) {
            (None, _) => Some(now),
            (Some(_), None) => None,
            (Some(started_at), Some(finished_at)) => Some((started_at + every_s).max(finished_at)),
        }
    }

    /// The user-changeable settings of the site.
    pub fn settings(&self) -> SiteSettings {
        SiteSettings {
            pages_per_minute: self.pages_per_minute,
            max_pages: self.max_pages,
            exclude_patterns: self.exclude_patterns.0.clone(),
            ignore_query_params: self.ignore_query_params.0.clone(),
            canonical_ignore_params: self.canonical_ignore_params.0.clone(),
            pagination_selectors: self.pagination_selectors.0.clone(),
            error_patterns: self.error_patterns.0.clone(),
            disabled_checks: self.disabled_checks.0.clone(),
            notify_emails: self.notify_emails.0.clone(),
        }
    }
}

/// A row of `site_overview`: the site with its derived state and counters.
#[derive(Debug, Clone, FromRow)]
pub struct SiteOverviewRow {
    #[sqlx(flatten)]
    pub site: SiteRow,
    #[sqlx(try_from = "String")]
    pub state: SiteState,
    pub pages_total: i64,
    /// Of `pages_total`: linked files that are not HTML (see `pages::IS_FILE`).
    pub pages_files: i64,
    pub pages_due: i64,
    pub pages_queued: i64,
    /// Due pages that were never scanned.
    pub pages_new: i64,
    pub pages_retrying: i64,
    pub last_scan_at: Option<UnixSeconds>,
    pub open_errors: i64,
    pub open_warnings: i64,
    pub pages_with_issues: i64,
}

/// The values a caller chooses for a site, on creation and on update.
#[derive(Debug, Clone)]
pub struct SiteValues<'a> {
    pub name: &'a str,
    pub expect_noindex: bool,
    pub settings: &'a SiteSettings,
}

/// Sort orders of the site list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SiteSort {
    #[default]
    Name,
    ErrorsDesc,
    LastScanDesc,
}

/// Filters of the site list. Empty filters match everything.
#[derive(Debug, Clone, Default)]
pub struct SiteFilter {
    pub states: Vec<SiteState>,
    pub has_issues: Option<bool>,
    /// Substring of the name or origin.
    pub search: Option<String>,
    pub sort: SiteSort,
}

/// Inserts a site and returns its id. Fails with a unique violation if the
/// origin exists (see [`super::is_unique_violation`]).
pub async fn insert(
    conn: &mut SqliteConnection,
    origin: &str,
    values: &SiteValues<'_>,
    now: UnixSeconds,
) -> sqlx::Result<i64> {
    let s = values.settings;
    let result = sqlx::query(
        "INSERT INTO sites (
             origin, name, expect_noindex,
             pages_per_minute, max_pages,
             exclude_patterns, ignore_query_params, canonical_ignore_params,
             pagination_selectors, error_patterns, disabled_checks, notify_emails,
             created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(origin)
    .bind(values.name)
    .bind(values.expect_noindex)
    .bind(s.pages_per_minute)
    .bind(s.max_pages)
    .bind(Json(&s.exclude_patterns))
    .bind(Json(&s.ignore_query_params))
    .bind(Json(&s.canonical_ignore_params))
    .bind(Json(&s.pagination_selectors))
    .bind(Json(&s.error_patterns))
    .bind(Json(&s.disabled_checks))
    .bind(Json(&s.notify_emails))
    .bind(now)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(result.last_insert_rowid())
}

/// Writes the user-changeable values of a site. Returns whether the site exists.
pub async fn update(
    conn: &mut SqliteConnection,
    id: i64,
    values: &SiteValues<'_>,
    now: UnixSeconds,
) -> sqlx::Result<bool> {
    let s = values.settings;
    let result = sqlx::query(
        "UPDATE sites SET
             name = ?, expect_noindex = ?,
             pages_per_minute = ?, max_pages = ?,
             exclude_patterns = ?, ignore_query_params = ?, canonical_ignore_params = ?,
             pagination_selectors = ?, error_patterns = ?, disabled_checks = ?, notify_emails = ?,
             updated_at = ?
         WHERE id = ?",
    )
    .bind(values.name)
    .bind(values.expect_noindex)
    .bind(s.pages_per_minute)
    .bind(s.max_pages)
    .bind(Json(&s.exclude_patterns))
    .bind(Json(&s.ignore_query_params))
    .bind(Json(&s.canonical_ignore_params))
    .bind(Json(&s.pagination_selectors))
    .bind(Json(&s.error_patterns))
    .bind(Json(&s.disabled_checks))
    .bind(Json(&s.notify_emails))
    .bind(now)
    .bind(id)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Deletes a site with all its pages, issues and ignore rules. Returns whether it existed.
pub async fn delete(pool: &SqlitePool, id: i64) -> sqlx::Result<bool> {
    let result = sqlx::query("DELETE FROM sites WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// One site with state and counters.
pub async fn get_overview(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<SiteOverviewRow>> {
    sqlx::query_as("SELECT * FROM site_overview WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// A page of the filtered site list, plus the number of all matching sites.
pub async fn list_overview(
    pool: &SqlitePool,
    filter: &SiteFilter,
    limit: i64,
    offset: i64,
) -> sqlx::Result<(Vec<SiteOverviewRow>, i64)> {
    let mut count = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM site_overview");
    push_filter(&mut count, filter);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;

    let mut select = QueryBuilder::<Sqlite>::new("SELECT * FROM site_overview");
    push_filter(&mut select, filter);
    select.push(match filter.sort {
        SiteSort::Name => " ORDER BY name COLLATE NOCASE, id",
        SiteSort::ErrorsDesc => {
            " ORDER BY open_errors DESC, open_warnings DESC, name COLLATE NOCASE, id"
        }
        SiteSort::LastScanDesc => " ORDER BY last_scan_at DESC NULLS LAST, name COLLATE NOCASE, id",
    });
    select.push(" LIMIT ").push_bind(limit);
    select.push(" OFFSET ").push_bind(offset);
    let rows = select.build_query_as().fetch_all(pool).await?;

    Ok((rows, total))
}

fn push_filter(query: &mut QueryBuilder<Sqlite>, filter: &SiteFilter) {
    query.push(" WHERE 1 = 1");

    if !filter.states.is_empty() {
        query.push(" AND state IN (");
        let mut states = query.separated(", ");
        for state in &filter.states {
            states.push_bind(state.as_str());
        }
        query.push(")");
    }

    match filter.has_issues {
        Some(true) => {
            query.push(" AND (open_errors > 0 OR open_warnings > 0)");
        }
        Some(false) => {
            query.push(" AND open_errors = 0 AND open_warnings = 0");
        }
        None => {}
    }

    if let Some(search) = filter.search.as_deref().filter(|s| !s.is_empty()) {
        let pattern = format!("%{}%", escape_like(search));
        query
            .push(" AND (name LIKE ")
            .push_bind(pattern.clone())
            .push(" ESCAPE '\\' OR origin LIKE ")
            .push_bind(pattern)
            .push(" ESCAPE '\\')");
    }
}

/// One site as stored, without the derived state and counters.
pub async fn get(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<SiteRow>> {
    sqlx::query_as("SELECT * FROM sites WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// One site as stored, read inside a transaction.
pub async fn get_in(conn: &mut SqliteConnection, id: i64) -> sqlx::Result<Option<SiteRow>> {
    sqlx::query_as("SELECT * FROM sites WHERE id = ?")
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// Ids of the sites that should be crawled, i.e. all that aren't stopped.
pub async fn crawlable_ids(pool: &SqlitePool) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar("SELECT id FROM sites WHERE stopped = 0 ORDER BY id")
        .fetch_all(pool)
        .await
}

/// Stores the crawl pace of a site after a request.
pub async fn save_pace(
    conn: &mut SqliteConnection,
    id: i64,
    pace: &Pace,
    last_request_at: UnixSeconds,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sites SET
             throttle_factor = ?, fault_streak = ?, clean_streak = ?,
             backoff_until = ?, last_request_at = ?
         WHERE id = ?",
    )
    .bind(pace.throttle_factor)
    .bind(pace.fault_streak)
    .bind(pace.clean_streak)
    .bind(pace.backoff_until)
    .bind(last_request_at)
    .bind(id)
    .execute(conn)
    .await?;
    Ok(())
}

/// Notes that the sitemaps of a site were just read.
pub async fn set_sitemap_checked(
    conn: &mut SqliteConnection,
    id: i64,
    now: UnixSeconds,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE sites SET sitemap_checked_at = ? WHERE id = ?")
        .bind(now)
        .bind(id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Sets or lifts the `stopped` flag. Returns whether the site exists.
pub async fn set_stopped(
    conn: &mut SqliteConnection,
    id: i64,
    stopped: bool,
    now: UnixSeconds,
) -> sqlx::Result<bool> {
    let result = sqlx::query("UPDATE sites SET stopped = ?, updated_at = ? WHERE id = ?")
        .bind(stopped)
        .bind(now)
        .bind(id)
        .execute(conn)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Puts the crawl bookkeeping back to its initial values: not stopped, normal
/// pace, no backoff. Returns whether the site exists.
pub async fn reset_crawl(
    conn: &mut SqliteConnection,
    id: i64,
    now: UnixSeconds,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "UPDATE sites SET
             stopped = 0, throttle_factor = 1, backoff_until = NULL,
             fault_streak = 0, clean_streak = 0,
             updated_at = ?
         WHERE id = ?",
    )
    .bind(now)
    .bind(id)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Begins a new crawl of a site: the next number, started now, sitemaps not
/// read yet. Returns the number, or `None` if the site does not exist. The
/// pages are prepared by [`super::pages::begin_crawl`].
pub async fn begin_crawl(
    conn: &mut SqliteConnection,
    id: i64,
    now: UnixSeconds,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        "UPDATE sites SET
             crawl_seq = crawl_seq + 1, crawl_started_at = ?, crawl_finished_at = NULL,
             sitemap_checked_at = NULL
         WHERE id = ?
         RETURNING crawl_seq",
    )
    .bind(now)
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// Ends the running crawl of a site and notes how long it took and how many
/// pages it left.
pub async fn finish_crawl(
    conn: &mut SqliteConnection,
    id: i64,
    pages: i64,
    now: UnixSeconds,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sites SET
             crawl_finished_at = ?, last_crawl_s = ? - crawl_started_at, last_crawl_pages = ?
         WHERE id = ? AND crawl_finished_at IS NULL",
    )
    .bind(now)
    .bind(now)
    .bind(pages)
    .bind(id)
    .execute(conn)
    .await?;
    Ok(())
}

/// The number of the current crawl of a site, as it is stored right now.
pub async fn crawl_seq(conn: &mut SqliteConnection, id: i64) -> sqlx::Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT crawl_seq FROM sites WHERE id = ?")
            .bind(id)
            .fetch_optional(conn)
            .await?
            .unwrap_or(0),
    )
}
