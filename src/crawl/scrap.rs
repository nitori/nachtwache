//! Keeping the page list in step with what a page links to.
//!
//! Every page has one source. When the source is scanned and no longer leads
//! to a page, that page is scrapped, together with everything found through
//! it. It may be found again later through another page.

use std::collections::{BTreeMap, BTreeSet};

use sqlx::SqliteConnection;

use crate::db;
use crate::page::SourceKind;
use crate::time::UnixSeconds;

/// What a sync changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChildSync {
    pub added: u64,
    /// Pages whose link is gone. Pages found through them are deleted too but
    /// not counted here.
    pub removed: u64,
}

/// Makes the pages found through `page_id` match `found`, the paths the page
/// leads to now.
///
/// - A path that is new to the site becomes a page with this page as its
///   source, up to the site's `max_pages`.
/// - A path that is already known keeps its record and its source.
/// - A page that has this page as its source but is not in `found` is deleted.
/// - A page that has this page as its source gets the kind it is found with
///   now: a link may have moved into a pagination or out of one.
pub async fn sync_children(
    conn: &mut SqliteConnection,
    site_id: i64,
    max_pages: i64,
    page_id: i64,
    found: &BTreeMap<String, SourceKind>,
    now: UnixSeconds,
) -> sqlx::Result<ChildSync> {
    let mut sync = ChildSync::default();

    let mut gone = Vec::new();
    for child in db::pages::children(conn, page_id).await? {
        match found.get(&child.path) {
            None => gone.push(child.id),
            Some(kind) if *kind != child.source_kind => {
                db::pages::set_source_kind(conn, child.id, *kind).await?;
            }
            Some(_) => {}
        }
    }
    if !gone.is_empty() {
        db::pages::delete_many(conn, &gone).await?;
        sync.removed = gone.len() as u64;
    }

    // Deleting first makes room under the cap for what is found now.
    let mut total = db::pages::count(conn, site_id).await?;
    for (path, kind) in found {
        if total >= max_pages {
            break;
        }
        if db::pages::insert_found(conn, site_id, page_id, *kind, path, now).await? {
            sync.added += 1;
            total += 1;
        }
    }

    Ok(sync)
}

/// Makes the pages of a site match its sitemaps. `listed` maps each listed
/// path to the sitemap it is in; `wanted` are the listed paths that become
/// pages for being listed (of a sitemap of records only a sample is).
///
/// - A wanted path that is new to the site becomes a page with the sitemap as
///   its source, up to the site's `max_pages`.
/// - `in_sitemap` is set on every listed page, however it was found.
/// - With `complete` (every sitemap file was read), the flag is cleared on
///   pages that are no longer listed, and the pages that were only known from
///   a sitemap and are not wanted any more are deleted. Otherwise nothing is
///   taken away.
pub async fn sync_sitemap(
    conn: &mut SqliteConnection,
    site_id: i64,
    max_pages: i64,
    listed: &BTreeMap<String, String>,
    wanted: &BTreeSet<String>,
    complete: bool,
    now: UnixSeconds,
) -> sqlx::Result<ChildSync> {
    let mut sync = ChildSync::default();

    if complete {
        db::pages::clear_in_sitemap(conn, site_id).await?;
    }
    let mut unknown = mark_listed(conn, site_id, listed).await?;
    if complete {
        let gone: Vec<i64> = db::pages::sitemap_pages(conn, site_id)
            .await?
            .into_iter()
            .filter(|page| !wanted.contains(&page.path))
            .map(|page| page.id)
            .collect();
        sync.removed = db::pages::delete_many(conn, &gone).await?;
        if sync.removed > 0 {
            // A listed page can have been found through one that just went.
            unknown = mark_listed(conn, site_id, listed).await?;
        }
    }

    // Deleting first makes room under the cap for what is listed now.
    let mut total = db::pages::count(conn, site_id).await?;
    for (path, sitemap_url) in unknown {
        if !wanted.contains(path) {
            continue;
        }
        if total >= max_pages {
            break;
        }
        db::pages::insert_from_sitemap(conn, site_id, path, sitemap_url, now).await?;
        sync.added += 1;
        total += 1;
    }

    Ok(sync)
}

/// Sets `in_sitemap` on the listed pages that exist and returns the listed
/// paths that are not pages yet, each with its sitemap.
async fn mark_listed<'a>(
    conn: &mut SqliteConnection,
    site_id: i64,
    listed: &'a BTreeMap<String, String>,
) -> sqlx::Result<Vec<(&'a String, &'a String)>> {
    let mut unknown = Vec::new();
    for (path, sitemap_url) in listed {
        if !db::pages::mark_in_sitemap(conn, site_id, path).await? {
            unknown.push((path, sitemap_url));
        }
    }
    Ok(unknown)
}
