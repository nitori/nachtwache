//! Queries on `reports` and `report_entries`: what changed for the worse on a
//! site since the last report email.

use sqlx::{FromRow, SqliteConnection, SqlitePool};

use crate::issues::Severity;
use crate::report::EntryKind;
use crate::time::UnixSeconds;

/// Something to note in the collecting report of a site.
#[derive(Debug, Clone, Copy)]
pub struct NewEntry<'a> {
    pub kind: EntryKind,
    /// The page it is about; `None` for the site as a whole.
    pub path: Option<&'a str>,
    /// For `issue_opened`: the issue, its kind and its severity.
    pub issue: Option<(i64, &'a str, Severity)>,
    pub message: &'a str,
}

/// A closed report with its site and the numbers of the report before it.
#[derive(Debug, Clone, FromRow)]
pub struct ReportRow {
    pub id: i64,
    pub site_id: i64,
    pub site_name: String,
    pub origin: String,
    /// The site's numbers when the report was closed.
    pub pages: Option<i64>,
    pub errors: Option<i64>,
    pub warnings: Option<i64>,
    /// The numbers of the site's last report before this one that has any.
    pub previous_pages: Option<i64>,
    pub previous_errors: Option<i64>,
    pub previous_warnings: Option<i64>,
    /// Whether a crawl of the site was running when the report was closed.
    pub crawling: bool,
}

/// A row of `report_entries`.
#[derive(Debug, Clone, FromRow)]
pub struct EntryRow {
    pub report_id: i64,
    #[sqlx(try_from = "String")]
    pub kind: EntryKind,
    pub path: Option<String>,
    pub issue_kind: Option<String>,
    pub severity: Option<String>,
    pub message: String,
    /// For `issue_opened`: whether the issue is still open and not ignored.
    /// An entry of another kind always counts.
    pub current: bool,
}

/// The numbers across all sites, as they are right now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, FromRow)]
pub struct Totals {
    pub sites: i64,
    pub pages: i64,
    pub errors: i64,
    pub warnings: i64,
}

/// The id of the collecting report of a site; it is made if there is none.
async fn open_report(
    conn: &mut SqliteConnection,
    site_id: i64,
    now: UnixSeconds,
) -> sqlx::Result<i64> {
    let open = sqlx::query_scalar("SELECT id FROM reports WHERE site_id = ? AND closed_at IS NULL")
        .bind(site_id)
        .fetch_optional(&mut *conn)
        .await?;
    if let Some(id) = open {
        return Ok(id);
    }
    sqlx::query_scalar("INSERT INTO reports (site_id, created_at) VALUES (?, ?) RETURNING id")
        .bind(site_id)
        .bind(now)
        .fetch_one(conn)
        .await
}

/// Notes something in the collecting report of a site.
pub async fn add_entry(
    conn: &mut SqliteConnection,
    site_id: i64,
    entry: &NewEntry<'_>,
    now: UnixSeconds,
) -> sqlx::Result<()> {
    let report_id = open_report(conn, site_id, now).await?;
    let (issue_id, issue_kind, severity) = match entry.issue {
        Some((id, kind, severity)) => (Some(id), Some(kind), Some(severity.as_str())),
        None => (None, None, None),
    };
    sqlx::query(
        "INSERT INTO report_entries (report_id, kind, path, issue_id, issue_kind, severity, message, at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(report_id)
    .bind(entry.kind.as_str())
    .bind(entry.path)
    .bind(issue_id)
    .bind(issue_kind)
    .bind(severity)
    .bind(entry.message)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

/// Notes in the collecting report of a site that a crawl ended.
pub async fn crawl_ended(
    conn: &mut SqliteConnection,
    site_id: i64,
    now: UnixSeconds,
) -> sqlx::Result<()> {
    let report_id = open_report(conn, site_id, now).await?;
    sqlx::query("UPDATE reports SET crawl_finished_at = ? WHERE id = ?")
        .bind(now)
        .bind(report_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Closes the reports of all sites with the numbers the sites have right
/// now: their pages and their open issues that count. A site that has
/// nothing collecting gets a report all the same, so every site has one per
/// closing. Returns how many there are. They are found again by `now`, see
/// [`closed_at`].
pub async fn close_open(conn: &mut SqliteConnection, now: UnixSeconds) -> sqlx::Result<u64> {
    sqlx::query(
        "INSERT INTO reports (site_id, created_at)
         SELECT id, ? FROM sites
          WHERE id NOT IN (SELECT site_id FROM reports WHERE closed_at IS NULL)",
    )
    .bind(now)
    .execute(&mut *conn)
    .await?;
    let result = sqlx::query(
        "UPDATE reports SET
                closed_at = ?,
                pages = (SELECT COUNT(*) FROM pages p WHERE p.site_id = reports.site_id),
                errors = (SELECT COUNT(*) FROM issues i
                           WHERE i.site_id = reports.site_id AND i.resolved_at IS NULL
                             AND i.ignored = 0 AND i.severity = 'error'),
                warnings = (SELECT COUNT(*) FROM issues i
                             WHERE i.site_id = reports.site_id AND i.resolved_at IS NULL
                               AND i.ignored = 0 AND i.severity = 'warning')
          WHERE closed_at IS NULL",
    )
    .bind(now)
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}

/// The reports that were closed at `at`, by site name.
pub async fn closed_at(
    conn: &mut SqliteConnection,
    at: UnixSeconds,
) -> sqlx::Result<Vec<ReportRow>> {
    // The numbers before: those of the site's last earlier report. (Reports
    // that only collected had none in the first version of the table.)
    sqlx::query_as(
        "SELECT r.id, r.site_id, s.name AS site_name, s.origin, r.pages, r.errors, r.warnings,
                p.pages AS previous_pages, p.errors AS previous_errors,
                p.warnings AS previous_warnings,
                (s.stopped = 0 AND s.crawl_started_at IS NOT NULL
                 AND s.crawl_finished_at IS NULL) AS crawling
           FROM reports r
           JOIN sites s ON s.id = r.site_id
           LEFT JOIN reports p ON p.id = (
                SELECT q.id FROM reports q
                 WHERE q.site_id = r.site_id AND q.closed_at < r.closed_at
                   AND q.pages IS NOT NULL
                 ORDER BY q.closed_at DESC LIMIT 1)
          WHERE r.closed_at = ?
          ORDER BY s.name COLLATE NOCASE, s.id",
    )
    .bind(at)
    .fetch_all(conn)
    .await
}

/// The entries of the reports that were closed at `at`, in the order they
/// were noted.
pub async fn entries_closed_at(
    conn: &mut SqliteConnection,
    at: UnixSeconds,
) -> sqlx::Result<Vec<EntryRow>> {
    sqlx::query_as(
        "SELECT e.report_id, e.kind, e.path, e.issue_kind, e.severity, e.message,
                (e.issue_id IS NULL OR EXISTS (
                    SELECT 1 FROM issues i
                     WHERE i.id = e.issue_id AND i.resolved_at IS NULL AND i.ignored = 0
                )) AS current
           FROM report_entries e JOIN reports r ON r.id = e.report_id
          WHERE r.closed_at = ?
          ORDER BY e.id",
    )
    .bind(at)
    .fetch_all(conn)
    .await
}

/// The numbers across all sites.
pub async fn totals(conn: &mut SqliteConnection) -> sqlx::Result<Totals> {
    sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM sites) AS sites,
                (SELECT COUNT(*) FROM pages) AS pages,
                (SELECT COUNT(*) FROM issues
                  WHERE resolved_at IS NULL AND ignored = 0 AND severity = 'error') AS errors,
                (SELECT COUNT(*) FROM issues
                  WHERE resolved_at IS NULL AND ignored = 0 AND severity = 'warning') AS warnings",
    )
    .fetch_one(conn)
    .await
}

/// Deletes the reports that were closed before `before`, with their entries.
pub async fn prune(pool: &SqlitePool, before: UnixSeconds) -> sqlx::Result<u64> {
    let result = sqlx::query("DELETE FROM reports WHERE closed_at < ?")
        .bind(before)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}
