//! Queries on `dns_records` and `dns_changes`.

use sqlx::types::Json;
use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection, SqlitePool};

use crate::time::UnixSeconds;

/// A row of `dns_records`: what the last lookup of one name and type found.
#[derive(Debug, Clone, FromRow)]
pub struct DnsRecordRow {
    pub id: i64,
    pub site_id: i64,
    pub name: String,
    pub record_type: String,
    /// The values, sorted. Empty if there is no such record.
    pub rdata: Json<Vec<String>>,
    pub first_seen_at: UnixSeconds,
    pub checked_at: UnixSeconds,
    pub changed_at: Option<UnixSeconds>,
}

/// A row of `dns_changes`.
#[derive(Debug, Clone, FromRow)]
pub struct DnsChangeRow {
    pub id: i64,
    pub site_id: i64,
    pub name: String,
    pub record_type: String,
    pub old_rdata: Json<Vec<String>>,
    pub new_rdata: Json<Vec<String>>,
    pub changed_at: UnixSeconds,
}

/// A site whose DNS records are to be looked up.
#[derive(Debug, Clone, FromRow)]
pub struct DueSite {
    pub id: i64,
    pub origin: String,
}

/// Filters of the list of changes. Empty filters match everything.
#[derive(Debug, Clone, Default)]
pub struct ChangeFilter {
    pub name: Option<String>,
    pub record_type: Option<String>,
}

/// The sites whose records are due for a lookup. Development and staging
/// sites (`expect_noindex`) are left out: their DNS is not what goes live.
pub async fn due_sites(pool: &SqlitePool, now: UnixSeconds) -> sqlx::Result<Vec<DueSite>> {
    sqlx::query_as(
        "SELECT id, origin FROM sites
          WHERE expect_noindex = 0 AND (dns_check_at IS NULL OR dns_check_at <= ?)
          ORDER BY dns_check_at NULLS FIRST, id",
    )
    .bind(now)
    .fetch_all(pool)
    .await
}

/// Sets when the records of a site are looked up next; `None` asks for a
/// lookup as soon as possible. Returns whether the site exists.
pub async fn set_next_check(
    conn: &mut SqliteConnection,
    site_id: i64,
    at: Option<UnixSeconds>,
) -> sqlx::Result<bool> {
    let result = sqlx::query("UPDATE sites SET dns_check_at = ? WHERE id = ?")
        .bind(at)
        .bind(site_id)
        .execute(conn)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Stores what a lookup of one name and type found. The first answer is the
/// starting point; every later one that differs is a change. Returns the
/// values before a change, and `None` if it was none.
pub async fn record(
    conn: &mut SqliteConnection,
    site_id: i64,
    name: &str,
    record_type: &str,
    values: &[String],
    now: UnixSeconds,
) -> sqlx::Result<Option<Vec<String>>> {
    let known: Option<Json<Vec<String>>> = sqlx::query_scalar(
        "SELECT rdata FROM dns_records WHERE site_id = ? AND name = ? AND record_type = ?",
    )
    .bind(site_id)
    .bind(name)
    .bind(record_type)
    .fetch_optional(&mut *conn)
    .await?;

    let Some(Json(old)) = known else {
        sqlx::query(
            "INSERT INTO dns_records (site_id, name, record_type, rdata, first_seen_at, checked_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(site_id)
        .bind(name)
        .bind(record_type)
        .bind(Json(values))
        .bind(now)
        .bind(now)
        .execute(conn)
        .await?;
        return Ok(None);
    };

    let changed = old != values;
    sqlx::query(
        "UPDATE dns_records SET
             rdata = ?, checked_at = ?, changed_at = CASE WHEN ? THEN ? ELSE changed_at END
         WHERE site_id = ? AND name = ? AND record_type = ?",
    )
    .bind(Json(values))
    .bind(now)
    .bind(changed)
    .bind(now)
    .bind(site_id)
    .bind(name)
    .bind(record_type)
    .execute(&mut *conn)
    .await?;

    if changed {
        sqlx::query(
            "INSERT INTO dns_changes (site_id, name, record_type, old_rdata, new_rdata, changed_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(site_id)
        .bind(name)
        .bind(record_type)
        .bind(Json(&old))
        .bind(Json(values))
        .bind(now)
        .execute(conn)
        .await?;
    }
    Ok(changed.then_some(old))
}

/// A page of the records a site has right now, plus their number. Names and
/// types without a record are left out.
pub async fn list_records(
    pool: &SqlitePool,
    site_id: i64,
    limit: i64,
    offset: i64,
) -> sqlx::Result<(Vec<DnsRecordRow>, i64)> {
    let total =
        sqlx::query_scalar("SELECT COUNT(*) FROM dns_records WHERE site_id = ? AND rdata != '[]'")
            .bind(site_id)
            .fetch_one(pool)
            .await?;
    // The host and its domain before the names below them (`_dmarc.…`).
    let rows = sqlx::query_as(
        "SELECT * FROM dns_records
          WHERE site_id = ? AND rdata != '[]'
          ORDER BY name LIKE '\\_%' ESCAPE '\\', length(name) DESC, name, record_type
          LIMIT ? OFFSET ?",
    )
    .bind(site_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    Ok((rows, total))
}

/// A page of the changes of a site's records, newest first, plus their number.
pub async fn list_changes(
    pool: &SqlitePool,
    site_id: i64,
    filter: &ChangeFilter,
    limit: i64,
    offset: i64,
) -> sqlx::Result<(Vec<DnsChangeRow>, i64)> {
    let mut count = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM dns_changes");
    push_filter(&mut count, site_id, filter);
    let total = count.build_query_scalar().fetch_one(pool).await?;

    let mut select = QueryBuilder::<Sqlite>::new("SELECT * FROM dns_changes");
    push_filter(&mut select, site_id, filter);
    select.push(" ORDER BY changed_at DESC, id DESC");
    select.push(" LIMIT ").push_bind(limit);
    select.push(" OFFSET ").push_bind(offset);
    let rows = select.build_query_as().fetch_all(pool).await?;
    Ok((rows, total))
}

fn push_filter(query: &mut QueryBuilder<Sqlite>, site_id: i64, filter: &ChangeFilter) {
    query.push(" WHERE site_id = ").push_bind(site_id);
    if let Some(name) = &filter.name {
        query.push(" AND name = ").push_bind(name.clone());
    }
    if let Some(record_type) = &filter.record_type {
        query
            .push(" AND record_type = ")
            .push_bind(record_type.to_ascii_uppercase());
    }
}
