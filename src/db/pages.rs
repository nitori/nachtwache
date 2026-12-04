//! Queries on `pages`. For now only what the site endpoints need; the crawler
//! adds the rest.

use std::collections::HashMap;

use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection, SqlitePool};

use crate::time::UnixSeconds;

/// The path of a page together with the site it belongs to.
#[derive(Debug, FromRow)]
struct SitePath {
    site_id: i64,
    path: String,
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
/// into a seed, which detaches it from the page it was found on. A path that
/// is no longer listed only loses the flag; the page itself stays.
pub async fn set_always_scan(
    conn: &mut SqliteConnection,
    site_id: i64,
    paths: &[String],
    now: UnixSeconds,
) -> sqlx::Result<()> {
    for path in paths {
        sqlx::query(
            "INSERT INTO pages (site_id, path, source_kind, always_scan, discovered_at, next_scan_at)
             VALUES (?, ?, 'seed', 1, ?, ?)
             ON CONFLICT (site_id, path) DO UPDATE SET
                 always_scan = 1, source_kind = 'seed',
                 source_page_id = NULL, source_url = NULL",
        )
        .bind(site_id)
        .bind(path)
        .bind(now)
        .bind(now)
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

/// Makes every page of a site due now and clears its retry counter.
pub async fn mark_all_due(
    conn: &mut SqliteConnection,
    site_id: i64,
    now: UnixSeconds,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE pages SET next_scan_at = ?, attempt = 0 WHERE site_id = ?")
        .bind(now)
        .bind(site_id)
        .execute(conn)
        .await?;
    Ok(())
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
