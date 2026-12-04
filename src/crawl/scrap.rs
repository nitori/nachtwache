//! Keeping the page list in step with what a page links to.
//!
//! Every page has one source. When the source is scanned and no longer leads
//! to a page, that page is scrapped, together with everything found through
//! it. It may be found again later through another page.

use std::collections::BTreeSet;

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
pub async fn sync_children(
    conn: &mut SqliteConnection,
    site_id: i64,
    max_pages: i64,
    page_id: i64,
    found: &BTreeSet<String>,
    kind: SourceKind,
    now: UnixSeconds,
) -> sqlx::Result<ChildSync> {
    let mut sync = ChildSync::default();

    let gone: Vec<i64> = db::pages::children(conn, page_id)
        .await?
        .into_iter()
        .filter(|child| !found.contains(&child.path))
        .map(|child| child.id)
        .collect();
    if !gone.is_empty() {
        db::pages::delete_many(conn, &gone).await?;
        sync.removed = gone.len() as u64;
    }

    // Deleting first makes room under the cap for what is found now.
    let mut total = db::pages::count(conn, site_id).await?;
    for path in found {
        if total >= max_pages {
            break;
        }
        if db::pages::insert_found(conn, site_id, page_id, kind, path, now).await? {
            sync.added += 1;
            total += 1;
        }
    }

    Ok(sync)
}
