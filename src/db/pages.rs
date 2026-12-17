//! Queries on `pages` and the `page_overview` view.

use std::collections::{BTreeMap, HashMap};

use sqlx::types::Json;
use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection, SqlitePool};

use super::escape_like;
use crate::issues::Severity;
use crate::page::{PageState, SourceKind};
use crate::time::UnixSeconds;

/// A row of `pages`.
#[derive(Debug, Clone, FromRow)]
pub struct PageRow {
    pub id: i64,
    pub site_id: i64,
    pub path: String,

    #[sqlx(try_from = "String")]
    pub source_kind: SourceKind,
    pub source_page_id: Option<i64>,
    pub source_url: Option<String>,
    pub always_scan: bool,
    pub in_sitemap: bool,
    pub discovered_at: UnixSeconds,

    /// When the page is scanned next; `None` if it waits for nothing and
    /// is scanned again when the next crawl reaches it.
    pub next_scan_at: Option<UnixSeconds>,
    pub attempt: i64,
    pub last_scanned_at: Option<UnixSeconds>,
    pub scan_count: i64,
    pub not_found_streak: i64,

    pub status: Option<i64>,
    pub fetch_error: Option<String>,
    pub content_type: Option<String>,
    pub redirect_to: Option<String>,
    pub response_ms: Option<i64>,
    pub title: Option<String>,
    pub indexable: Option<bool>,

    pub open_errors: i64,
    pub open_warnings: i64,
    pub had_issues: bool,

    /// The crawl that reached the page last.
    pub crawl_seq: i64,
}

/// SQL, on a `pages` row called `p`: the page turned out to be a file (a PDF,
/// an image, a download). It answered 2xx with something that is not HTML and
/// has no open error or warning. Files are kept, because a link to one can
/// break, but the lists leave them out. The same rule is in the
/// `site_overview` view (`pages_files`).
pub const IS_FILE: &str = "(COALESCE(p.status, 0) BETWEEN 200 AND 299
                            AND lower(COALESCE(p.content_type, '')) NOT LIKE 'text/html%'
                            AND lower(COALESCE(p.content_type, '')) NOT LIKE 'application/xhtml+xml%'
                            AND p.open_errors = 0 AND p.open_warnings = 0)";

/// Whether the page list shows files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FileFilter {
    /// Pages only: the default.
    #[default]
    Hide,
    /// Pages and files.
    Include,
    /// Files only.
    Only,
}

/// SQL for [`PageRow::is_ok`], on a `pages` row called `p`.
pub const IS_OK: &str = "(p.last_scanned_at IS NOT NULL AND p.attempt = 0
                          AND p.open_errors = 0 AND p.open_warnings = 0)";

impl PageRow {
    /// Whether the page carries the tag `ok`: its last scan gave a result and
    /// left no open error or warning. A page that was never scanned, or that
    /// waits for another attempt after a fault, is not known to be fine.
    pub fn is_ok(&self) -> bool {
        self.last_scanned_at.is_some()
            && self.attempt == 0
            && self.open_errors == 0
            && self.open_warnings == 0
    }
}

/// A row of `page_overview`: the page with its source, tags and derived state.
#[derive(Debug, Clone, FromRow)]
pub struct PageOverviewRow {
    #[sqlx(flatten)]
    pub page: PageRow,
    pub origin: String,
    pub source_path: Option<String>,
    pub children_count: i64,
    pub ignored_issues: i64,
    /// Kinds of the open, non-ignored issues.
    pub tags: Json<Vec<String>>,
    /// How many of those issues there are of each kind.
    pub tag_counts: Json<BTreeMap<String, i64>>,
    /// Never `Fetching`: only the running crawler knows that.
    #[sqlx(try_from = "String")]
    pub state: PageState,
}

/// The path of a page together with the site it belongs to.
#[derive(Debug, FromRow)]
struct SitePath {
    site_id: i64,
    path: String,
}

/// Where a page was found.
#[derive(Debug, Clone, FromRow)]
pub struct PageSource {
    #[sqlx(try_from = "String")]
    pub kind: SourceKind,
    /// The page it was found on, with its path (`link`, `redirect`).
    pub page_id: Option<i64>,
    pub path: Option<String>,
    /// The crawl that reached the page last.
    pub crawl_seq: i64,
}

/// A page found through another page.
#[derive(Debug, Clone, FromRow)]
pub struct ChildPage {
    pub id: i64,
    pub path: String,
    #[sqlx(try_from = "String")]
    pub source_kind: SourceKind,
    /// The crawl that reached the page last.
    pub crawl_seq: i64,
}

/// What a finished scan learned about a page.
#[derive(Debug, Clone, Default)]
pub struct ScanResult {
    pub status: Option<i64>,
    pub fetch_error: Option<String>,
    pub content_type: Option<String>,
    pub redirect_to: Option<String>,
    pub response_ms: Option<i64>,
    pub title: Option<String>,
    /// Whether search engines may index it; `None` if it is not an HTML page.
    pub indexable: Option<bool>,
    /// 404/410 scans in a row, including this one.
    pub not_found_streak: i64,
}

/// HTTP status filter of the page list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusFilter {
    /// One status code, e.g. 404.
    Exact(i64),
    /// A class: 4 for all 4xx.
    Class(i64),
}

/// Sort orders of the page list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PageSort {
    #[default]
    Path,
    OpenErrorsDesc,
    LastScannedDesc,
    NextScan,
}

/// Filters of the page list. Empty filters match everything.
#[derive(Debug, Clone, Default)]
pub struct PageFilter {
    pub has_issues: Option<bool>,
    /// Pages carrying any of these tags; `ok` means no open error or warning.
    pub tags: Vec<String>,
    /// Pages with an open issue of any of these severities.
    pub severities: Vec<Severity>,
    pub states: Vec<PageState>,
    /// Ids of the pages being fetched right now, to tell `fetching` apart.
    pub fetching: Vec<i64>,
    pub status: Option<StatusFilter>,
    pub in_sitemap: Option<bool>,
    pub source_page_id: Option<i64>,
    pub files: FileFilter,
    /// Substring of the path.
    pub search: Option<String>,
    pub sort: PageSort,
}

/// The `always_scan` paths of the given sites, sorted, keyed by site id.
pub async fn always_scan_paths(
    pool: &SqlitePool,
    site_ids: &[i64],
) -> sqlx::Result<HashMap<i64, Vec<String>>> {
    let mut paths: HashMap<i64, Vec<String>> = HashMap::new();
    if site_ids.is_empty() {
        return Ok(paths);
    }

    let mut query = QueryBuilder::<Sqlite>::new(
        "SELECT site_id, path FROM pages WHERE always_scan = 1 AND site_id IN (",
    );
    let mut ids = query.separated(", ");
    for id in site_ids {
        ids.push_bind(*id);
    }
    query.push(") ORDER BY site_id, path");

    let rows: Vec<SitePath> = query.build_query_as().fetch_all(pool).await?;
    for row in rows {
        paths.entry(row.site_id).or_default().push(row.path);
    }
    Ok(paths)
}

/// Makes exactly the given paths the `always_scan` pages of a site.
///
/// A new path becomes a seed page that is due at once. A known page is turned
/// into a seed, which detaches it from the page it was found on. Either way
/// the page belongs to the site's current crawl. A path that is no longer
/// listed only loses the flag; the page stays until a crawl does not reach it.
pub async fn set_always_scan(
    conn: &mut SqliteConnection,
    site_id: i64,
    paths: &[String],
    now: UnixSeconds,
) -> sqlx::Result<()> {
    for path in paths {
        sqlx::query(
            "INSERT INTO pages (site_id, path, source_kind, always_scan, discovered_at,
                                next_scan_at, crawl_seq)
             VALUES (?, ?, 'seed', 1, ?, ?, (SELECT crawl_seq FROM sites WHERE id = ?))
             ON CONFLICT (site_id, path) DO UPDATE SET
                 always_scan = 1, source_kind = 'seed',
                 source_page_id = NULL, source_url = NULL,
                 next_scan_at = CASE WHEN pages.crawl_seq < excluded.crawl_seq
                                     THEN excluded.next_scan_at ELSE pages.next_scan_at END,
                 crawl_seq = excluded.crawl_seq",
        )
        .bind(site_id)
        .bind(path)
        .bind(now)
        .bind(now)
        .bind(site_id)
        .execute(&mut *conn)
        .await?;
    }

    let mut query =
        QueryBuilder::<Sqlite>::new("UPDATE pages SET always_scan = 0 WHERE site_id = ");
    query.push_bind(site_id);
    query.push(" AND always_scan = 1");
    if !paths.is_empty() {
        query.push(" AND path NOT IN (");
        let mut listed = query.separated(", ");
        for path in paths {
            listed.push_bind(path.as_str());
        }
        query.push(")");
    }
    query.build().execute(&mut *conn).await?;

    Ok(())
}

/// Prepares the pages of a site for crawl number `seq`: nothing waits for a
/// scan any more, except the `always_scan` pages. The crawl starts from them,
/// so they are reached and due.
pub async fn begin_crawl(
    conn: &mut SqliteConnection,
    site_id: i64,
    seq: i64,
    now: UnixSeconds,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE pages SET next_scan_at = NULL, attempt = 0 WHERE site_id = ?")
        .bind(site_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "UPDATE pages SET crawl_seq = ?, next_scan_at = ? WHERE site_id = ? AND always_scan = 1",
    )
    .bind(seq)
    .bind(now)
    .bind(site_id)
    .execute(conn)
    .await?;
    Ok(())
}

/// Whether pages of a site still wait for a scan, now or at a later time (a
/// retry). A crawl has ended when none does.
pub async fn has_pending(conn: &mut SqliteConnection, site_id: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pages WHERE site_id = ? AND next_scan_at IS NOT NULL)",
    )
    .bind(site_id)
    .fetch_one(conn)
    .await
}

/// A page that a crawl no longer reached.
#[derive(Debug, Clone, FromRow)]
pub struct GonePage {
    pub path: String,
    pub title: Option<String>,
}

/// The pages of a site that crawl number `seq` did not reach and that are
/// worth a note in the report as gone: pages that answered with 2xx when
/// they were last scanned and whose link is gone, or that a sitemap no
/// longer lists. Left out:
///
/// - what was only found through another page that was not reached either:
///   that one stands for them;
/// - a page a sitemap still lists (it is merely not in this week's sample);
/// - the later pages of a paginated list.
///
/// Call before [`delete_unreached`].
pub async fn unreached_gone(
    conn: &mut SqliteConnection,
    site_id: i64,
    seq: i64,
) -> sqlx::Result<Vec<GonePage>> {
    sqlx::query_as(
        "SELECT p.path, p.title
           FROM pages p LEFT JOIN pages s ON s.id = p.source_page_id
          WHERE p.site_id = ? AND p.crawl_seq < ?
            AND p.status BETWEEN 200 AND 299
            AND p.in_sitemap = 0 AND p.source_kind != 'pagination'
            AND (s.id IS NULL OR s.crawl_seq >= ?)
          ORDER BY p.path",
    )
    .bind(site_id)
    .bind(seq)
    .bind(seq)
    .fetch_all(conn)
    .await
}

/// Deletes the pages of a site that crawl number `seq` did not reach, with
/// their issues. Returns how many there were.
pub async fn delete_unreached(
    conn: &mut SqliteConnection,
    site_id: i64,
    seq: i64,
) -> sqlx::Result<u64> {
    let result = sqlx::query("DELETE FROM pages WHERE site_id = ? AND crawl_seq < ?")
        .bind(site_id)
        .bind(seq)
        .execute(conn)
        .await?;
    Ok(result.rows_affected())
}

/// Deletes all pages and all issues (page and site level) of a site.
pub async fn delete_all(conn: &mut SqliteConnection, site_id: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM issues WHERE site_id = ?")
        .bind(site_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM pages WHERE site_id = ?")
        .bind(site_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

// --- scheduling -------------------------------------------------------------

/// `next_scan_at` of a page whose rescan was asked for explicitly. Such pages
/// go ahead of everything else.
pub const SCAN_NOW: UnixSeconds = 0;

/// The due page of a site that should be scanned next, by priority:
/// explicitly requested, `always_scan`, open issues or retrying, never
/// scanned, had issues before, then the rest; longest-waiting first.
pub async fn next_due(
    pool: &SqlitePool,
    site_id: i64,
    now: UnixSeconds,
) -> sqlx::Result<Option<PageRow>> {
    sqlx::query_as(
        "SELECT * FROM pages
          WHERE site_id = ? AND next_scan_at <= ?
          ORDER BY CASE
                     WHEN next_scan_at = 0 THEN 0
                     WHEN always_scan = 1 THEN 1
                     WHEN open_errors > 0 OR open_warnings > 0 OR attempt > 0 THEN 2
                     WHEN last_scanned_at IS NULL THEN 3
                     WHEN had_issues = 1 THEN 4
                     ELSE 5
                   END,
                   next_scan_at, id
          LIMIT 1",
    )
    .bind(site_id)
    .bind(now)
    .fetch_optional(pool)
    .await
}

/// When the earliest waiting page of a site becomes due; `None` if none waits.
pub async fn earliest_due_at(pool: &SqlitePool, site_id: i64) -> sqlx::Result<Option<UnixSeconds>> {
    sqlx::query_scalar("SELECT MIN(next_scan_at) FROM pages WHERE site_id = ?")
        .bind(site_id)
        .fetch_one(pool)
        .await
}

/// Makes one page due ahead of everything else. Returns whether it exists.
pub async fn request_scan(pool: &SqlitePool, site_id: i64, page_id: i64) -> sqlx::Result<bool> {
    let result =
        sqlx::query("UPDATE pages SET next_scan_at = ?, attempt = 0 WHERE id = ? AND site_id = ?")
            .bind(SCAN_NOW)
            .bind(page_id)
            .bind(site_id)
            .execute(pool)
            .await?;
    Ok(result.rows_affected() > 0)
}

/// Makes the pages a filter matches due ahead of everything else. Returns
/// how many there are.
pub async fn request_scan_of(
    pool: &SqlitePool,
    site_id: i64,
    filter: &PageFilter,
) -> sqlx::Result<u64> {
    let mut query = QueryBuilder::<Sqlite>::new("UPDATE pages SET next_scan_at = ");
    query.push_bind(SCAN_NOW);
    query.push(", attempt = 0 WHERE id IN (SELECT p.id FROM page_overview p");
    push_filter(&mut query, site_id, filter);
    query.push(")");
    Ok(query.build().execute(pool).await?.rows_affected())
}

// --- scan results -----------------------------------------------------------

/// Records a temporary fault: the page keeps its last good result (title,
/// links) and is tried again at `retry_at`.
pub async fn record_retry(
    conn: &mut SqliteConnection,
    page_id: i64,
    status: Option<i64>,
    fetch_error: Option<&str>,
    response_ms: Option<i64>,
    retry_at: UnixSeconds,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE pages SET
             status = ?, fetch_error = ?, response_ms = ?,
             attempt = attempt + 1, next_scan_at = ?
         WHERE id = ?",
    )
    .bind(status)
    .bind(fetch_error)
    .bind(response_ms)
    .bind(retry_at)
    .bind(page_id)
    .execute(conn)
    .await?;
    Ok(())
}

/// Records the result of a finished scan. The page waits for nothing after
/// it: the next crawl scans it again.
pub async fn record_result(
    conn: &mut SqliteConnection,
    page_id: i64,
    result: &ScanResult,
    now: UnixSeconds,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE pages SET
             status = ?, fetch_error = ?, content_type = ?, redirect_to = ?,
             response_ms = ?, title = ?, indexable = ?, not_found_streak = ?,
             attempt = 0, last_scanned_at = ?, next_scan_at = NULL,
             scan_count = scan_count + 1
         WHERE id = ?",
    )
    .bind(result.status)
    .bind(result.fetch_error.as_deref())
    .bind(result.content_type.as_deref())
    .bind(result.redirect_to.as_deref())
    .bind(result.response_ms)
    .bind(result.title.as_deref())
    .bind(result.indexable)
    .bind(result.not_found_streak)
    .bind(now)
    .bind(page_id)
    .execute(conn)
    .await?;
    Ok(())
}

// --- sources ----------------------------------------------------------------

/// Where a page was found, as it is stored right now. `None` if the page no
/// longer exists.
pub async fn source_of(
    conn: &mut SqliteConnection,
    page_id: i64,
) -> sqlx::Result<Option<PageSource>> {
    sqlx::query_as(
        "SELECT p.source_kind AS kind, p.source_page_id AS page_id, sp.path AS path,
                p.crawl_seq AS crawl_seq
           FROM pages p LEFT JOIN pages sp ON sp.id = p.source_page_id
          WHERE p.id = ?",
    )
    .bind(page_id)
    .fetch_optional(conn)
    .await
}

/// The pages that were found through the given page.
pub async fn children(conn: &mut SqliteConnection, page_id: i64) -> sqlx::Result<Vec<ChildPage>> {
    sqlx::query_as(
        "SELECT id, path, source_kind, crawl_seq FROM pages WHERE source_page_id = ? ORDER BY path",
    )
    .bind(page_id)
    .fetch_all(conn)
    .await
}

/// Changes how the source of a page leads to it.
pub async fn set_source_kind(
    conn: &mut SqliteConnection,
    page_id: i64,
    kind: SourceKind,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE pages SET source_kind = ? WHERE id = ?")
        .bind(kind.as_str())
        .bind(page_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Number of pages of a site that crawl number `seq` has reached.
pub async fn count_reached(
    conn: &mut SqliteConnection,
    site_id: i64,
    seq: i64,
) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(*) FROM pages WHERE site_id = ? AND crawl_seq >= ?")
        .bind(site_id)
        .bind(seq)
        .fetch_one(conn)
        .await
}

/// Adds a page found on `source_page_id`, due at once, as part of crawl
/// number `seq`. A path that is already known keeps its record. Returns
/// whether a page was added.
pub async fn insert_found(
    conn: &mut SqliteConnection,
    site_id: i64,
    source_page_id: i64,
    kind: SourceKind,
    path: &str,
    seq: i64,
    now: UnixSeconds,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "INSERT INTO pages (site_id, path, source_kind, source_page_id, discovered_at,
                            next_scan_at, crawl_seq)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (site_id, path) DO NOTHING",
    )
    .bind(site_id)
    .bind(path)
    .bind(kind.as_str())
    .bind(source_page_id)
    .bind(now)
    .bind(now)
    .bind(seq)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// A known page that crawl number `seq` has not reached yet is reached now,
/// through a link on `source_page_id`: that page becomes its source, and it
/// is due. Returns whether there was such a page.
pub async fn reach_found(
    conn: &mut SqliteConnection,
    site_id: i64,
    source_page_id: i64,
    kind: SourceKind,
    path: &str,
    seq: i64,
    now: UnixSeconds,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "UPDATE pages SET
             crawl_seq = ?, next_scan_at = ?, attempt = 0,
             source_kind = ?, source_page_id = ?, source_url = NULL
         WHERE site_id = ? AND path = ? AND crawl_seq < ?",
    )
    .bind(seq)
    .bind(now)
    .bind(kind.as_str())
    .bind(source_page_id)
    .bind(site_id)
    .bind(path)
    .bind(seq)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// The pages found through `page_id` that crawl number `seq` has not reached
/// yet are taken along: the page could not say what it links to now, so what
/// it linked to before stays and is scanned. Returns how many there were.
pub async fn carry_over_children(
    conn: &mut SqliteConnection,
    page_id: i64,
    seq: i64,
    now: UnixSeconds,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "UPDATE pages SET crawl_seq = ?, next_scan_at = ?, attempt = 0
          WHERE source_page_id = ? AND crawl_seq < ?",
    )
    .bind(seq)
    .bind(now)
    .bind(page_id)
    .bind(seq)
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}

// --- sitemaps -----------------------------------------------------------------

/// Forgets which pages of a site are listed in its sitemaps.
pub async fn clear_in_sitemap(conn: &mut SqliteConnection, site_id: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE pages SET in_sitemap = 0 WHERE site_id = ? AND in_sitemap = 1")
        .bind(site_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Marks a known page as listed in a sitemap. Returns whether the page exists.
pub async fn mark_in_sitemap(
    conn: &mut SqliteConnection,
    site_id: i64,
    path: &str,
) -> sqlx::Result<bool> {
    let result = sqlx::query("UPDATE pages SET in_sitemap = 1 WHERE site_id = ? AND path = ?")
        .bind(site_id)
        .bind(path)
        .execute(conn)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Adds a page that a sitemap lists, due at once, as part of crawl number
/// `seq`. A path that is already known keeps its record. Returns whether a
/// page was added.
pub async fn insert_from_sitemap(
    conn: &mut SqliteConnection,
    site_id: i64,
    path: &str,
    sitemap_url: &str,
    seq: i64,
    now: UnixSeconds,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "INSERT INTO pages (site_id, path, source_kind, source_url, in_sitemap,
                            discovered_at, next_scan_at, crawl_seq)
         VALUES (?, ?, 'sitemap', ?, 1, ?, ?, ?)
         ON CONFLICT (site_id, path) DO NOTHING",
    )
    .bind(site_id)
    .bind(path)
    .bind(sitemap_url)
    .bind(now)
    .bind(now)
    .bind(seq)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// A known page that crawl number `seq` has not reached yet is reached now,
/// through a sitemap: the sitemap becomes its source, and it is due. Returns
/// whether there was such a page.
pub async fn reach_from_sitemap(
    conn: &mut SqliteConnection,
    site_id: i64,
    path: &str,
    sitemap_url: &str,
    seq: i64,
    now: UnixSeconds,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "UPDATE pages SET
             crawl_seq = ?, next_scan_at = ?, attempt = 0,
             source_kind = 'sitemap', source_page_id = NULL, source_url = ?
         WHERE site_id = ? AND path = ? AND crawl_seq < ?",
    )
    .bind(seq)
    .bind(now)
    .bind(sitemap_url)
    .bind(site_id)
    .bind(path)
    .bind(seq)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// The pages only known from a sitemap that crawl number `seq` has not
/// reached yet are taken along: the sitemaps could not be read in full, so
/// what they listed before stays and is scanned.
pub async fn carry_over_sitemap_pages(
    conn: &mut SqliteConnection,
    site_id: i64,
    seq: i64,
    now: UnixSeconds,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "UPDATE pages SET crawl_seq = ?, next_scan_at = ?, attempt = 0
          WHERE site_id = ? AND source_kind = 'sitemap' AND crawl_seq < ?",
    )
    .bind(seq)
    .bind(now)
    .bind(site_id)
    .bind(seq)
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}

/// Whether none of the `always_scan` pages of a site could be reached: each
/// one's last finished scan ended without a response.
pub async fn seeds_unreachable(conn: &mut SqliteConnection, site_id: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT COUNT(*) > 0
            AND COUNT(*) = SUM(last_scanned_at IS NOT NULL AND fetch_error IS NOT NULL
                               AND attempt = 0)
           FROM pages WHERE site_id = ? AND always_scan = 1",
    )
    .bind(site_id)
    .fetch_one(conn)
    .await
}

/// Deletes pages. Everything found through them goes with them (the foreign
/// key cascades), and so do their issues.
pub async fn delete_many(conn: &mut SqliteConnection, page_ids: &[i64]) -> sqlx::Result<u64> {
    let mut deleted = 0;
    // Stay well below SQLite's limit on bound parameters.
    for chunk in page_ids.chunks(500) {
        let mut query = QueryBuilder::<Sqlite>::new("DELETE FROM pages WHERE id IN (");
        let mut ids = query.separated(", ");
        for id in chunk {
            ids.push_bind(*id);
        }
        query.push(")");
        deleted += query.build().execute(&mut *conn).await?.rows_affected();
    }
    Ok(deleted)
}

// --- API reads --------------------------------------------------------------

/// One page of a site with source, tags and state.
pub async fn get_overview(
    pool: &SqlitePool,
    site_id: i64,
    page_id: i64,
) -> sqlx::Result<Option<PageOverviewRow>> {
    sqlx::query_as("SELECT * FROM page_overview WHERE id = ? AND site_id = ?")
        .bind(page_id)
        .bind(site_id)
        .fetch_optional(pool)
        .await
}

/// A page of the filtered page list of a site, plus the number of all matching pages.
pub async fn list_overview(
    pool: &SqlitePool,
    site_id: i64,
    filter: &PageFilter,
    limit: i64,
    offset: i64,
) -> sqlx::Result<(Vec<PageOverviewRow>, i64)> {
    let mut count = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM page_overview p");
    push_filter(&mut count, site_id, filter);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;

    let mut select = QueryBuilder::<Sqlite>::new("SELECT p.* FROM page_overview p");
    push_filter(&mut select, site_id, filter);
    select.push(match filter.sort {
        PageSort::Path => " ORDER BY p.path, p.id",
        PageSort::OpenErrorsDesc => {
            " ORDER BY p.open_errors DESC, p.open_warnings DESC, p.path, p.id"
        }
        PageSort::LastScannedDesc => " ORDER BY p.last_scanned_at DESC NULLS LAST, p.path, p.id",
        PageSort::NextScan => " ORDER BY p.next_scan_at NULLS LAST, p.path, p.id",
    });
    select.push(" LIMIT ").push_bind(limit);
    select.push(" OFFSET ").push_bind(offset);
    let rows = select.build_query_as().fetch_all(pool).await?;

    Ok((rows, total))
}

fn push_filter(query: &mut QueryBuilder<Sqlite>, site_id: i64, filter: &PageFilter) {
    const OPEN_ISSUE: &str = "EXISTS (SELECT 1 FROM issues i
                               WHERE i.page_id = p.id AND i.resolved_at IS NULL AND i.ignored = 0";

    query.push(" WHERE p.site_id = ").push_bind(site_id);

    match filter.files {
        FileFilter::Hide => {
            query.push(" AND NOT ").push(IS_FILE);
        }
        FileFilter::Only => {
            query.push(" AND ").push(IS_FILE);
        }
        FileFilter::Include => {}
    }

    match filter.has_issues {
        Some(true) => {
            query.push(" AND (p.open_errors > 0 OR p.open_warnings > 0)");
        }
        Some(false) => {
            query.push(" AND p.open_errors = 0 AND p.open_warnings = 0");
        }
        None => {}
    }

    if !filter.tags.is_empty() {
        query.push(" AND (0");
        if filter.tags.iter().any(|tag| tag == "ok") {
            query.push(" OR ").push(IS_OK);
        }
        let kinds: Vec<&str> = filter
            .tags
            .iter()
            .map(String::as_str)
            .filter(|tag| *tag != "ok")
            .collect();
        if !kinds.is_empty() {
            query.push(" OR ").push(OPEN_ISSUE).push(" AND i.kind IN (");
            let mut list = query.separated(", ");
            for kind in kinds {
                list.push_bind(kind.to_owned());
            }
            query.push("))");
        }
        query.push(")");
    }

    if !filter.severities.is_empty() {
        query
            .push(" AND ")
            .push(OPEN_ISSUE)
            .push(" AND i.severity IN (");
        let mut list = query.separated(", ");
        for severity in &filter.severities {
            list.push_bind(severity.as_str());
        }
        query.push("))");
    }

    if !filter.states.is_empty() {
        // The view can't know `fetching`; the ids of those pages are passed in.
        let stored: Vec<&str> = filter
            .states
            .iter()
            .filter(|state| **state != PageState::Fetching)
            .map(|state| state.as_str())
            .collect();
        let wants_fetching = filter.states.contains(&PageState::Fetching);

        query.push(" AND (0");
        if !stored.is_empty() {
            query.push(" OR (p.state IN (");
            let mut list = query.separated(", ");
            for state in stored {
                list.push_bind(state);
            }
            query.push(")");
            push_id_list(query, " AND p.id NOT IN (", &filter.fetching);
            query.push(")");
        }
        if wants_fetching {
            push_id_list(query, " OR p.id IN (", &filter.fetching);
        }
        query.push(")");
    }

    match filter.status {
        Some(StatusFilter::Exact(code)) => {
            query.push(" AND p.status = ").push_bind(code);
        }
        Some(StatusFilter::Class(class)) => {
            query
                .push(" AND p.status >= ")
                .push_bind(class * 100)
                .push(" AND p.status < ")
                .push_bind(class * 100 + 100);
        }
        None => {}
    }

    if let Some(in_sitemap) = filter.in_sitemap {
        query.push(" AND p.in_sitemap = ").push_bind(in_sitemap);
    }
    if let Some(source) = filter.source_page_id {
        query.push(" AND p.source_page_id = ").push_bind(source);
    }
    if let Some(search) = filter.search.as_deref().filter(|s| !s.is_empty()) {
        query
            .push(" AND p.path LIKE ")
            .push_bind(format!("%{}%", escape_like(search)))
            .push(" ESCAPE '\\'");
    }
}

/// Pushes `<prefix>id, id, …)`; nothing at all for an empty list.
fn push_id_list(query: &mut QueryBuilder<Sqlite>, prefix: &str, ids: &[i64]) {
    if ids.is_empty() {
        return;
    }
    query.push(prefix);
    let mut list = query.separated(", ");
    for id in ids {
        list.push_bind(*id);
    }
    query.push(")");
}
