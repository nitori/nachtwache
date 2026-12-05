//! The crawl loop of one site: wait for the site's pace, take the next due
//! page, scan it, repeat. Ends when the site is stopped or deleted.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;

use super::CrawlerHandle;
use super::scan::{self, ScanContext, ScanOutcome};
use super::{sitemap, throttle};
use crate::db;
use crate::db::pages::PageRow;
use crate::time::{self, UnixSeconds};

/// Longest sleep of an idle worker. Changes normally wake it at once; this
/// only bounds the wait if a wake-up is ever missed.
const MAX_IDLE_SLEEP_S: i64 = 300;
/// Pause after an unexpected error (e.g. the database is busy), before trying again.
const ERROR_PAUSE_S: i64 = 30;

/// Scans the due page of a site with the highest priority. Returns the page
/// and how its scan ended, or `None` if nothing is due or the site is gone
/// or stopped. No pacing: that is the job of [`run`].
pub async fn scan_next(
    ctx: &ScanContext,
    handle: &CrawlerHandle,
    site_id: i64,
) -> anyhow::Result<Option<(PageRow, ScanOutcome)>> {
    let Some(site) = db::sites::get(&ctx.db, site_id).await? else {
        return Ok(None);
    };
    if site.stopped {
        return Ok(None);
    }
    // Once a day, before the first page: the sitemaps may know new pages.
    if sitemap::is_due(&site, time::now(), ctx.rescan_after_s)
        && db::pages::next_due(&ctx.db, site_id, time::now())
            .await?
            .is_some()
    {
        sitemap::refresh(ctx, &site).await?;
    }
    let Some(page) = db::pages::next_due(&ctx.db, site_id, time::now()).await? else {
        return Ok(None);
    };

    let _fetching = handle.mark_fetching(site_id, &page);
    let outcome = scan::scan_page(ctx, &site, &page).await?;
    Ok(Some((page, outcome)))
}

/// Runs the crawl loop of a site until the site is stopped or deleted.
/// `wake` interrupts a wait, so that changes take effect at once.
pub async fn run(ctx: ScanContext, handle: CrawlerHandle, site_id: i64, wake: Arc<Notify>) {
    // When the last request finished, and the pause chosen after it.
    let mut last_request_at: Option<UnixSeconds> = None;
    let mut pause_s: Option<i64> = None;

    loop {
        let site = match db::sites::get(&ctx.db, site_id).await {
            Ok(Some(site)) if !site.stopped => site,
            Ok(_) => return,
            Err(err) => {
                tracing::error!(site_id, error = ?err, "cannot load site");
                sleep_or_wake(ERROR_PAUSE_S, &wake).await;
                continue;
            }
        };
        let now = time::now();

        // After a restart the stored time of the last request applies, with
        // the shortest pause, so a restart never causes a burst.
        let last = last_request_at.or(site.last_request_at);
        let pause = match pause_s {
            Some(pause) => pause,
            None => {
                // Fast while pages that were never scanned are waiting, slow
                // for the rescans of known pages.
                let discovering = db::pages::has_new(&ctx.db, site_id, now)
                    .await
                    .unwrap_or(false);
                let (min, max) = site.settings().interval_bounds(discovering);
                let max = if last_request_at.is_some() { max } else { min };
                *pause_s.insert(throttle::next_interval_s(min, max, site.throttle_factor))
            }
        };
        let allowed_at = last
            .map_or(now, |at| at + pause)
            .max(site.backoff_until.unwrap_or(now));
        if allowed_at > now {
            sleep_or_wake(allowed_at - now, &wake).await;
            continue;
        }

        match scan_next(&ctx, &handle, site_id).await {
            Ok(Some((page, outcome))) => {
                tracing::debug!(site_id, path = %page.path, ?outcome, "scanned");
                handle.count(site_id, &outcome);
                last_request_at = Some(time::now());
                pause_s = None;
            }
            Ok(None) => {
                // Nothing is due: sleep until the next page is.
                let wait = match db::pages::earliest_due_at(&ctx.db, site_id).await {
                    Ok(Some(due_at)) => (due_at - time::now()).clamp(1, MAX_IDLE_SLEEP_S),
                    _ => MAX_IDLE_SLEEP_S,
                };
                sleep_or_wake(wait, &wake).await;
            }
            Err(err) => {
                tracing::error!(site_id, error = ?err, "scan failed");
                last_request_at = Some(time::now());
                pause_s = None;
                sleep_or_wake(ERROR_PAUSE_S, &wake).await;
            }
        }
    }
}

async fn sleep_or_wake(seconds: i64, wake: &Notify) {
    let duration = Duration::from_secs(u64::try_from(seconds).unwrap_or(0));
    tokio::select! {
        () = tokio::time::sleep(duration) => {}
        () = wake.notified() => {}
    }
}
