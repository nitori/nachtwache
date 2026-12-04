//! Queries on `ignore_rules` and the `ignore_rule_overview` view.

use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection, SqlitePool};

use crate::time::UnixSeconds;

/// A row of `ignore_rules`.
#[derive(Debug, Clone, FromRow)]
pub struct IgnoreRuleRow {
    pub id: i64,
    pub site_id: i64,
    pub kind: String,
    /// Exactly one of `path` and `path_pattern` is set.
    pub path: Option<String>,
    pub path_pattern: Option<String>,
    /// `None` = any.
    pub fingerprint: Option<String>,
    pub note: String,
    pub created_at: UnixSeconds,
}

/// A row of `ignore_rule_overview`.
#[derive(Debug, Clone, FromRow)]
pub struct IgnoreRuleOverviewRow {
    #[sqlx(flatten)]
    pub rule: IgnoreRuleRow,
    /// Open issues the rule silences right now.
    pub matching_issues: i64,
}

/// The fields of a new rule.
#[derive(Debug, Clone, Copy)]
pub struct NewIgnoreRule<'a> {
    pub kind: &'a str,
    pub path: Option<&'a str>,
    pub path_pattern: Option<&'a str>,
    pub fingerprint: Option<&'a str>,
    pub note: &'a str,
}

/// All rules of a site, oldest first.
pub async fn for_site(
    conn: &mut SqliteConnection,
    site_id: i64,
) -> sqlx::Result<Vec<IgnoreRuleRow>> {
    sqlx::query_as("SELECT * FROM ignore_rules WHERE site_id = ? ORDER BY id")
        .bind(site_id)
        .fetch_all(conn)
        .await
}

/// Adds a rule and returns its id.
pub async fn insert(
    conn: &mut SqliteConnection,
    site_id: i64,
    rule: &NewIgnoreRule<'_>,
    now: UnixSeconds,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "INSERT INTO ignore_rules (site_id, kind, path, path_pattern, fingerprint, note, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         RETURNING id",
    )
    .bind(site_id)
    .bind(rule.kind)
    .bind(rule.path)
    .bind(rule.path_pattern)
    .bind(rule.fingerprint)
    .bind(rule.note)
    .bind(now)
    .fetch_one(conn)
    .await
}

/// Deletes a rule. Returns whether it existed.
pub async fn delete(conn: &mut SqliteConnection, site_id: i64, rule_id: i64) -> sqlx::Result<bool> {
    let result = sqlx::query("DELETE FROM ignore_rules WHERE id = ? AND site_id = ?")
        .bind(rule_id)
        .bind(site_id)
        .execute(conn)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn get_overview(
    pool: &SqlitePool,
    site_id: i64,
    rule_id: i64,
) -> sqlx::Result<Option<IgnoreRuleOverviewRow>> {
    sqlx::query_as("SELECT * FROM ignore_rule_overview WHERE id = ? AND site_id = ?")
        .bind(rule_id)
        .bind(site_id)
        .fetch_optional(pool)
        .await
}

/// A page of the rules of a site, newest first, plus the number of all
/// matching rules. `kind` narrows the list to rules for one kind of issue.
pub async fn list_overview(
    pool: &SqlitePool,
    site_id: i64,
    kind: Option<&str>,
    limit: i64,
    offset: i64,
) -> sqlx::Result<(Vec<IgnoreRuleOverviewRow>, i64)> {
    let filter = |query: &mut QueryBuilder<Sqlite>| {
        query.push(" WHERE site_id = ").push_bind(site_id);
        if let Some(kind) = kind {
            query.push(" AND kind = ").push_bind(kind.to_owned());
        }
    };

    let mut count = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM ignore_rule_overview");
    filter(&mut count);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;

    let mut select = QueryBuilder::<Sqlite>::new("SELECT * FROM ignore_rule_overview");
    filter(&mut select);
    select.push(" ORDER BY id DESC");
    select.push(" LIMIT ").push_bind(limit);
    select.push(" OFFSET ").push_bind(offset);
    let rows = select.build_query_as().fetch_all(pool).await?;

    Ok((rows, total))
}
