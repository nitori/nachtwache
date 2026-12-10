//! Keeping the page list in step with what a crawl finds.
//!
//! A crawl reaches pages: it starts from the always-scan pages and the
//! sitemaps, and every page it scans leads to more. A page belongs to whoever
//! reaches it first in a crawl; that is its source. What a crawl has not
//! reached when it ends is scrapped, with its issues.

use std::collections::{BTreeMap, BTreeSet};

use sqlx::SqliteConnection;

use crate::db;
use crate::page::SourceKind;
use crate::time::UnixSeconds;

/// The crawl that takes pages in.
#[derive(Debug, Clone, Copy)]
pub struct Crawl {
    pub site_id: i64,
    /// The site's cap on the number of pages.
    pub max_pages: i64,
    /// The number of the site's current crawl.
    pub seq: i64,
    pub now: UnixSeconds,
}

/// What a sync changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChildSync {
    /// Paths that are new to the site.
    pub added: u64,
    /// Known pages that the crawl had not reached before.
    pub reached: u64,
    /// Pages whose link is gone. Pages found through them are deleted too but
    /// not counted here.
    pub removed: u64,
}

/// Takes in what `page_id` leads to now: `found`, its paths. The crawl has
/// reached the page itself.
///
/// - A path that is new to the site becomes a page with this page as its
///   source, up to the site's `max_pages`.
/// - A known page that the crawl has not reached yet is reached now, and
///   this page becomes its source.
/// - A page the crawl has reached already keeps its record and its source.
///   If this page is its source, it gets the kind it is found with now: a
///   link may have moved into a pagination or out of one.
/// - A page that this page led to earlier in the same crawl, and no longer
///   does, is deleted. That happens when a page is scanned again on request.
/// - What the page led to in an earlier crawl is left alone. Another page may
///   still reach it; if none does, it goes when the crawl ends.
pub async fn sync_children(
    conn: &mut SqliteConnection,
    crawl: Crawl,
    page_id: i64,
    found: &BTreeMap<String, SourceKind>,
) -> sqlx::Result<ChildSync> {
    let Crawl {
        site_id,
        max_pages,
        seq,
        now,
    } = crawl;
    let mut sync = ChildSync::default();

    let mut gone = Vec::new();
    for child in db::pages::children(conn, page_id).await? {
        if child.crawl_seq < seq {
            continue;
        }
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

    // Deleting first makes room under the cap for what is found now. The cap
    // counts what the crawl has reached: the rest may be gone at its end.
    let mut total = db::pages::count_reached(conn, site_id, seq).await?;
    for (path, kind) in found {
        if total >= max_pages {
            break;
        }
        if db::pages::reach_found(conn, site_id, page_id, *kind, path, seq, now).await? {
            sync.reached += 1;
            total += 1;
        } else if db::pages::insert_found(conn, site_id, page_id, *kind, path, seq, now).await? {
            sync.added += 1;
            total += 1;
        }
    }

    Ok(sync)
}

/// Takes in what the sitemaps of a site list, at the start of a crawl.
/// `listed` maps each listed path to the sitemap it is in; `wanted`
/// are the listed paths that become pages for being listed (of a sitemap of
/// records only a sample is).
///
/// - A wanted path that is new to the site becomes a page with the sitemap as
///   its source, up to the site's `max_pages`.
/// - A wanted page that the crawl has not reached yet is reached now, and the
///   sitemap becomes its source.
/// - `in_sitemap` is set on every listed page, however it was found. With
///   `complete` (every sitemap file was read) it is cleared on the others.
/// - Without `complete`, the pages that were only known from a sitemap are
///   taken along: nothing is taken away for a file that could not be read.
pub async fn sync_sitemap(
    conn: &mut SqliteConnection,
    crawl: Crawl,
    listed: &BTreeMap<String, String>,
    wanted: &BTreeSet<String>,
    complete: bool,
) -> sqlx::Result<ChildSync> {
    let Crawl {
        site_id,
        max_pages,
        seq,
        now,
    } = crawl;
    let mut sync = ChildSync::default();

    if complete {
        db::pages::clear_in_sitemap(conn, site_id).await?;
    } else {
        sync.reached += db::pages::carry_over_sitemap_pages(conn, site_id, seq, now).await?;
    }

    let mut total = db::pages::count_reached(conn, site_id, seq).await?;
    for (path, sitemap_url) in listed {
        if wanted.contains(path) && total < max_pages {
            if db::pages::reach_from_sitemap(conn, site_id, path, sitemap_url, seq, now).await? {
                sync.reached += 1;
                total += 1;
            } else if db::pages::insert_from_sitemap(conn, site_id, path, sitemap_url, seq, now)
                .await?
            {
                sync.added += 1;
                total += 1;
            }
        }
        db::pages::mark_in_sitemap(conn, site_id, path).await?;
    }

    Ok(sync)
}
