//! Queries on `issues` and the `issue_overview` view, and the issue counters
//! kept on `pages`.

use serde_json::Value;
use sqlx::types::Json;
use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection, SqlitePool};

use crate::issues::{Finding, Severity};
use crate::time::UnixSeconds;

/// A row of `issues`.
#[derive(Debug, Clone, FromRow)]
pub struct IssueRow {
    pub id: i64,
    pub site_id: i64,
    /// `None` for an issue about the site as a whole.
    pub page_id: Option<i64>,
    pub kind: String,
    #[sqlx(try_from = "String")]
    pub severity: Severity,
    pub fingerprint: String,
    pub message: String,
    pub details: Json<Value>,
    /// For issues about a link: the page the link leads to.
    pub related_page_id: Option<i64>,
    pub first_seen_at: UnixSeconds,
    pub last_seen_at: UnixSeconds,
    /// `None` while the issue is open.
    pub resolved_at: Option<UnixSeconds>,
    pub ignored: bool,
    pub ignore_rule_id: Option<i64>,
    pub notified_at: Option<UnixSeconds>,
}

/// A row of `issue_overview`: the issue with its site's origin and page's path.
#[derive(Debug, Clone, FromRow)]
pub struct IssueOverviewRow {
    #[sqlx(flatten)]
    pub issue: IssueRow,
    pub origin: String,
    pub page_path: Option<String>,
}

/// An open issue as far as ignore rules are concerned.
#[derive(Debug, Clone, FromRow)]
pub struct OpenIssue {
    pub id: i64,
    pub kind: String,
    pub fingerprint: String,
    pub page_path: String,
    pub ignore_rule_id: Option<i64>,
    pub ignored: bool,
}

/// A finding on its way into the table.
#[derive(Debug, Clone, Copy)]
pub struct SeenIssue<'a> {
    pub site_id: i64,
    /// The page that carries the issue; `None` for the site as a whole.
    pub page_id: Option<i64>,
    pub related_page_id: Option<i64>,
    pub finding: &'a Finding,
    /// The ignore rule that silences it, if any.
    pub ignore_rule_id: Option<i64>,
}

/// A group of issues that one scan decides about as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope<'a> {
    /// The issues about the page itself.
    Page(i64),
    /// The issues about a link to this page, wherever they sit: on the page
    /// with the link, or on the site if a sitemap lists the page.
    LinksTo(i64),
    /// The issues of these kinds about the site as a whole.
    Site { site_id: i64, kinds: &'a [&'a str] },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StateFilter {
    #[default]
    Open,
    Resolved,
    All,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IgnoredFilter {
    /// Only issues that count.
    #[default]
    Hide,
    /// Only ignored issues.
    Only,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelFilter {
    /// Issues about the site as a whole.
    Site,
    /// Issues on a page.
    Page,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IssueSort {
    #[default]
    FirstSeenDesc,
    LastSeenDesc,
    /// Errors, then warnings, then info.
    Severity,
}

/// Filters of the issue lists. Empty filters match everything.
#[derive(Debug, Clone, Default)]
pub struct IssueFilter {
    pub site_id: Option<i64>,
    pub state: StateFilter,
    pub severities: Vec<Severity>,
    pub kind: Option<String>,
    pub page_id: Option<i64>,
    pub level: Option<LevelFilter>,
    pub ignored: IgnoredFilter,
    /// First seen at or after.
    pub since: Option<UnixSeconds>,
    pub sort: IssueSort,
}

/// A tag of a site with the number of pages carrying it.
#[derive(Debug, Clone, FromRow)]
pub struct TagCount {
    pub tag: String,
    /// The most serious severity among the open issues of this kind.
    #[sqlx(try_from = "String")]
    pub severity: Severity,
    pub pages: i64,
}

// --- writing ----------------------------------------------------------------

/// Opens an issue for a finding, or refreshes the open issue of the same kind
/// and fingerprint on the same page. Returns the issue's id and whether it
/// was opened by this call.
pub async fn upsert(
    conn: &mut SqliteConnection,
    seen: &SeenIssue<'_>,
    now: UnixSeconds,
) -> sqlx::Result<(i64, bool)> {
    let finding = seen.finding;
    let known = sqlx::query_scalar(
        "UPDATE issues SET
             severity = ?, message = ?, details = ?, related_page_id = ?, last_seen_at = ?,
             ignored = ?, ignore_rule_id = ?
         WHERE site_id = ? AND ifnull(page_id, 0) = ifnull(?, 0) AND kind = ? AND fingerprint = ?
           AND resolved_at IS NULL
         RETURNING id",
    )
    .bind(finding.severity.as_str())
    .bind(finding.message.as_str())
    .bind(Json(&finding.details))
    .bind(seen.related_page_id)
    .bind(now)
    .bind(seen.ignore_rule_id.is_some())
    .bind(seen.ignore_rule_id)
    .bind(seen.site_id)
    .bind(seen.page_id)
    .bind(finding.kind)
    .bind(finding.fingerprint.as_str())
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(id) = known {
        return Ok((id, false));
    }

    let id = sqlx::query_scalar(
        "INSERT INTO issues (site_id, page_id, kind, severity, fingerprint, message, details,
                             related_page_id, first_seen_at, last_seen_at, ignored, ignore_rule_id)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         RETURNING id",
    )
    .bind(seen.site_id)
    .bind(seen.page_id)
    .bind(finding.kind)
    .bind(finding.severity.as_str())
    .bind(finding.fingerprint.as_str())
    .bind(finding.message.as_str())
    .bind(Json(&finding.details))
    .bind(seen.related_page_id)
    .bind(now)
    .bind(now)
    .bind(seen.ignore_rule_id.is_some())
    .bind(seen.ignore_rule_id)
    .fetch_one(conn)
    .await?;
    Ok((id, true))
}

/// Resolves the open issues of a scope that were not seen again. Returns the
/// pages that carried them, once per resolved issue.
pub async fn resolve_unseen(
    conn: &mut SqliteConnection,
    scope: Scope<'_>,
    seen_ids: &[i64],
    now: UnixSeconds,
) -> sqlx::Result<Vec<i64>> {
    if matches!(scope, Scope::Site { kinds: [], .. }) {
        return Ok(Vec::new());
    }

    let mut query = QueryBuilder::<Sqlite>::new("UPDATE issues SET resolved_at = ");
    query.push_bind(now).push(" WHERE resolved_at IS NULL AND ");
    match scope {
        Scope::Page(page_id) => {
            query
                .push("page_id = ")
                .push_bind(page_id)
                .push(" AND related_page_id IS NULL");
        }
        Scope::LinksTo(page_id) => {
            query.push("related_page_id = ").push_bind(page_id);
        }
        Scope::Site { site_id, kinds } => {
            query
                .push("site_id = ")
                .push_bind(site_id)
                .push(" AND page_id IS NULL AND related_page_id IS NULL AND kind IN (");
            let mut list = query.separated(", ");
            for kind in kinds {
                list.push_bind(*kind);
            }
            query.push(")");
        }
    }
    if !seen_ids.is_empty() {
        query.push(" AND id NOT IN (");
        let mut ids = query.separated(", ");
        for id in seen_ids {
            ids.push_bind(*id);
        }
        query.push(")");
    }
    query.push(" RETURNING page_id");
    let pages: Vec<Option<i64>> = query.build_query_scalar().fetch_all(conn).await?;
    Ok(pages.into_iter().flatten().collect())
}

/// The open page issues of a site with the path of their page.
pub async fn open_on_pages(
    conn: &mut SqliteConnection,
    site_id: i64,
) -> sqlx::Result<Vec<OpenIssue>> {
    sqlx::query_as(
        "SELECT i.id, i.kind, i.fingerprint, p.path AS page_path, i.ignore_rule_id, i.ignored
           FROM issues i JOIN pages p ON p.id = i.page_id
          WHERE i.site_id = ? AND i.resolved_at IS NULL",
    )
    .bind(site_id)
    .fetch_all(conn)
    .await
}

/// Marks an issue as ignored by a rule, or as counting again.
pub async fn set_ignored(
    conn: &mut SqliteConnection,
    issue_id: i64,
    rule_id: Option<i64>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE issues SET ignored = ?, ignore_rule_id = ? WHERE id = ?")
        .bind(rule_id.is_some())
        .bind(rule_id)
        .bind(issue_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Brings the issue counters of pages in line with their open issues: the
/// given pages, or all pages of the site.
pub async fn refresh_page_counters(
    conn: &mut SqliteConnection,
    site_id: i64,
    page_ids: Option<&[i64]>,
) -> sqlx::Result<()> {
    const OPEN: &str = "(SELECT COUNT(*) FROM issues i
                          WHERE i.page_id = pages.id AND i.resolved_at IS NULL AND i.ignored = 0
                            AND i.severity = ";

    let mut query = QueryBuilder::<Sqlite>::new("UPDATE pages SET open_errors = ");
    query.push(OPEN).push("'error'), open_warnings = ");
    query.push(OPEN).push("'warning') WHERE site_id = ");
    query.push_bind(site_id);
    push_page_ids(&mut query, page_ids);
    query.build().execute(&mut *conn).await?;

    // Remembered for the scan order: pages that had issues are checked sooner.
    let mut query = QueryBuilder::<Sqlite>::new(
        "UPDATE pages SET had_issues = 1
          WHERE had_issues = 0 AND (open_errors > 0 OR open_warnings > 0) AND site_id = ",
    );
    query.push_bind(site_id);
    push_page_ids(&mut query, page_ids);
    query.build().execute(&mut *conn).await?;

    Ok(())
}

fn push_page_ids(query: &mut QueryBuilder<Sqlite>, page_ids: Option<&[i64]>) {
    let Some(page_ids) = page_ids else { return };
    // An empty list matches no page.
    query.push(" AND id IN (");
    let mut ids = query.separated(", ");
    ids.push("NULL");
    for id in page_ids {
        ids.push_bind(*id);
    }
    query.push(")");
}

// --- API reads --------------------------------------------------------------

pub async fn get_overview(
    pool: &SqlitePool,
    site_id: i64,
    issue_id: i64,
) -> sqlx::Result<Option<IssueOverviewRow>> {
    sqlx::query_as("SELECT * FROM issue_overview WHERE id = ? AND site_id = ?")
        .bind(issue_id)
        .bind(site_id)
        .fetch_optional(pool)
        .await
}

/// A page of the filtered issue list, plus the number of all matching issues.
pub async fn list_overview(
    pool: &SqlitePool,
    filter: &IssueFilter,
    limit: i64,
    offset: i64,
) -> sqlx::Result<(Vec<IssueOverviewRow>, i64)> {
    let mut count = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM issue_overview i");
    push_filter(&mut count, filter);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;

    let mut select = QueryBuilder::<Sqlite>::new("SELECT i.* FROM issue_overview i");
    push_filter(&mut select, filter);
    select.push(match filter.sort {
        IssueSort::FirstSeenDesc => " ORDER BY i.first_seen_at DESC, i.id DESC",
        IssueSort::LastSeenDesc => " ORDER BY i.last_seen_at DESC, i.id DESC",
        IssueSort::Severity => {
            " ORDER BY CASE i.severity WHEN 'error' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END,
                       i.first_seen_at DESC, i.id DESC"
        }
    });
    select.push(" LIMIT ").push_bind(limit);
    select.push(" OFFSET ").push_bind(offset);
    let rows = select.build_query_as().fetch_all(pool).await?;

    Ok((rows, total))
}

fn push_filter(query: &mut QueryBuilder<Sqlite>, filter: &IssueFilter) {
    query.push(" WHERE 1");

    if let Some(site_id) = filter.site_id {
        query.push(" AND i.site_id = ").push_bind(site_id);
    }
    match filter.state {
        StateFilter::Open => query.push(" AND i.resolved_at IS NULL"),
        StateFilter::Resolved => query.push(" AND i.resolved_at IS NOT NULL"),
        StateFilter::All => query,
    };
    if !filter.severities.is_empty() {
        query.push(" AND i.severity IN (");
        let mut list = query.separated(", ");
        for severity in &filter.severities {
            list.push_bind(severity.as_str());
        }
        query.push(")");
    }
    if let Some(kind) = &filter.kind {
        query.push(" AND i.kind = ").push_bind(kind.clone());
    }
    if let Some(page_id) = filter.page_id {
        query.push(" AND i.page_id = ").push_bind(page_id);
    }
    match filter.level {
        Some(LevelFilter::Site) => query.push(" AND i.page_id IS NULL"),
        Some(LevelFilter::Page) => query.push(" AND i.page_id IS NOT NULL"),
        None => query,
    };
    match filter.ignored {
        IgnoredFilter::Hide => query.push(" AND i.ignored = 0"),
        IgnoredFilter::Only => query.push(" AND i.ignored = 1"),
        IgnoredFilter::All => query,
    };
    if let Some(since) = filter.since {
        query.push(" AND i.first_seen_at >= ").push_bind(since);
    }
}

/// Number of pages of a site without an open error or warning: the `ok` tag.
/// Files are not counted, as they are not listed.
pub async fn ok_page_count(pool: &SqlitePool, site_id: i64) -> sqlx::Result<i64> {
    let sql = format!(
        "SELECT COUNT(*) FROM pages p WHERE p.site_id = ? AND {} AND NOT {}",
        super::pages::IS_OK,
        super::pages::IS_FILE
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(site_id)
        .fetch_one(pool)
        .await
}

/// The tags of a site's pages: each kind of open, counting issue with the
/// number of pages that carry it. Most serious first.
pub async fn tag_counts(pool: &SqlitePool, site_id: i64) -> sqlx::Result<Vec<TagCount>> {
    sqlx::query_as(
        "SELECT t.kind AS tag,
                CASE t.rank WHEN 0 THEN 'error' WHEN 1 THEN 'warning' ELSE 'info' END AS severity,
                t.pages
           FROM (
               SELECT i.kind,
                      MIN(CASE i.severity WHEN 'error' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END) AS rank,
                      COUNT(DISTINCT i.page_id) AS pages
                 FROM issues i
                WHERE i.site_id = ? AND i.page_id IS NOT NULL
                  AND i.resolved_at IS NULL AND i.ignored = 0
                GROUP BY i.kind
           ) AS t
          ORDER BY t.rank, t.kind",
    )
    .bind(site_id)
    .fetch_all(pool)
    .await
}
