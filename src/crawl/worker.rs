//! The crawl loop of one site: wait until the site's rate allows the next
//! request, take the next due page, scan it, repeat. One full crawl after
//! the other. Ends when the site is stopped or deleted.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use super::CrawlerHandle;
use super::scan::{self, ScanContext, ScanOutcome};
use super::{sitemap, throttle};
use crate::db;
use crate::db::pages::PageRow;
use crate::time;

/// Longest sleep of an idle worker. Changes normally wake it at once; this
/// only bounds the wait if a wake-up is ever missed.
const MAX_IDLE_SLEEP: Duration = Duration::from_secs(300);
/// Pause after an unexpected error (e.g. the database is busy), before trying again.
const ERROR_PAUSE: Duration = Duration::from_secs(30);

/// Scans the due page of a site with the highest priority. Returns the page
/// and how its scan ended, or `None` if nothing is due or the site is gone
/// or stopped. No pacing: that is the job of [`run`].
///
/// Crawls begin and end here. When the next crawl is due it is begun, and
/// the sitemaps are read before its first page. When a running crawl has
/// nothing left to scan, it is ended.
pub async fn scan_next(
    ctx: &ScanContext,
    handle: &CrawlerHandle,
    site_id: i64,
) -> anyhow::Result<Option<(PageRow, ScanOutcome)>> {
    let Some(mut site) = db::sites::get(&ctx.db, site_id).await? else {
        return Ok(None);
    };
    if site.stopped {
        return Ok(None);
    }

    let now = time::now();
    if site
        .next_crawl_at(ctx.crawl_every_s, now)
        .is_some_and(|at| at <= now)
    {
        let mut tx = ctx.db.begin().await?;
        super::begin(&mut tx, site_id, now).await?;
        tx.commit().await?;
        let Some(begun) = db::sites::get(&ctx.db, site_id).await? else {
            return Ok(None);
        };
        site = begun;
    }
    // Before the first page of a crawl: the sitemaps may know more pages.
    if site.crawl_running() && site.sitemap_checked_at.is_none() {
        sitemap::refresh(ctx, &site).await?;
    }

    let Some(page) = db::pages::next_due(&ctx.db, site_id, time::now()).await? else {
        super::finish_if_done(&ctx.db, site_id, time::now()).await?;
        return Ok(None);
    };

    let _fetching = handle.mark_fetching(site_id, &page);
    let outcome = scan::scan_page(ctx, &site, &page).await?;
    Ok(Some((page, outcome)))
}

/// Runs the crawl loop of a site until the site is stopped or deleted.
/// `wake` interrupts a wait, so that changes take effect at once.
pub async fn run(ctx: ScanContext, handle: CrawlerHandle, site_id: i64, wake: Arc<Notify>) {
    // When the last request started, and the random factor for the gap after it.
    let mut last_start: Option<Instant> = None;
    let mut jitter = throttle::jitter();

    loop {
        let site = match db::sites::get(&ctx.db, site_id).await {
            Ok(Some(site)) if !site.stopped => site,
            Ok(_) => return,
            Err(err) => {
                tracing::error!(site_id, error = ?err, "cannot load site");
                sleep_or_wake(ERROR_PAUSE, &wake).await;
                continue;
            }
        };

        // The rate counts from the start of one request to the start of the
        // next, so slow answers don't lower it. Read on every round: a
        // changed rate applies to the request that is waiting.
        let gap = throttle::request_gap(site.pages_per_minute, site.throttle_factor);
        let wait = match last_start {
            Some(start) => (start + gap.mul_f64(jitter)).saturating_duration_since(Instant::now()),
            // After a restart the stored time of the last request applies, so
            // a restart never causes a burst.
            None => site.last_request_at.map_or(Duration::ZERO, |at| {
                gap.saturating_sub(seconds(time::now() - at))
            }),
        };
        let wait = wait.max(seconds(
            site.backoff_until.map_or(0, |until| until - time::now()),
        ));
        if !wait.is_zero() {
            sleep_or_wake(wait, &wake).await;
            continue;
        }

        let started = Instant::now();
        match scan_next(&ctx, &handle, site_id).await {
            Ok(Some((page, outcome))) => {
                tracing::debug!(site_id, path = %page.path, ?outcome, "scanned");
                handle.count(site_id, &outcome);
                last_start = Some(started);
                jitter = throttle::jitter();
            }
            Ok(None) => {
                // Nothing is due: sleep until a page is (a retry), or until
                // the next crawl begins.
                let now = time::now();
                let page_due_at = db::pages::earliest_due_at(&ctx.db, site_id)
                    .await
                    .ok()
                    .flatten();
                let crawl_due_at = match db::sites::get(&ctx.db, site_id).await {
                    Ok(Some(site)) => site.next_crawl_at(ctx.crawl_every_s, now),
                    _ => None,
                };
                let wait = [page_due_at, crawl_due_at]
                    .into_iter()
                    .flatten()
                    .min()
                    .map_or(MAX_IDLE_SLEEP, |at| {
                        seconds((at - now).max(1)).min(MAX_IDLE_SLEEP)
                    });
                sleep_or_wake(wait, &wake).await;
            }
            Err(err) => {
                tracing::error!(site_id, error = ?err, "scan failed");
                last_start = Some(started);
                sleep_or_wake(ERROR_PAUSE, &wake).await;
            }
        }
    }
}

/// A number of seconds as a duration; none for a negative number.
fn seconds(seconds: i64) -> Duration {
    Duration::from_secs(u64::try_from(seconds).unwrap_or(0))
}

async fn sleep_or_wake(duration: Duration, wake: &Notify) {
    tokio::select! {
        () = tokio::time::sleep(duration) => {}
        () = wake.notified() => {}
    }
}
