//! The crawler: one worker per site, kept in step with the database by a
//! supervisor. See `docs/plan.md`, section 3.

pub mod fetch;
pub mod links;
pub mod robots;
pub mod scan;
pub mod scrap;
pub mod sitemap;
pub mod throttle;
pub mod worker;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sqlx::SqlitePool;
use tokio::sync::Notify;
use tokio::task::{AbortHandle, JoinSet};

use crate::config::Config;
use crate::db;
use crate::db::pages::PageRow;
use fetch::Fetcher;
use scan::{ScanContext, ScanOutcome};

/// How often the supervisor compares workers and sites without being asked.
const RECONCILE_EVERY: Duration = Duration::from_secs(30);

/// The page a site's worker is fetching right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentPage {
    pub page_id: i64,
    pub path: String,
}

/// How often the crawler says in the log what it did, if it did anything.
const SUMMARY_EVERY: Duration = Duration::from_secs(300);

/// What the workers did since the last summary in the log.
#[derive(Debug, Default, PartialEq, Eq)]
struct Tally {
    /// Scans that ended with a result.
    scanned: u64,
    /// Requests that hit a temporary fault and will be tried again.
    retries: u64,
    sites: HashSet<i64>,
}

impl Tally {
    fn record(&mut self, site_id: i64, outcome: &ScanOutcome) {
        match outcome {
            ScanOutcome::Finished => self.scanned += 1,
            ScanOutcome::Retry { .. } => self.retries += 1,
        }
        self.sites.insert(site_id);
    }

    /// The line for the log, or `None` if nothing happened. Starts over.
    /// `held_back`: requests that waited for the ceiling per IP address.
    fn summary(&mut self, minutes: u64, held_back: u64) -> Option<String> {
        let tally = std::mem::take(self);
        if tally.scanned == 0 && tally.retries == 0 {
            return None;
        }
        let plural = |n: u64| if n == 1 { "" } else { "s" };
        let sites = tally.sites.len() as u64;
        let mut line = format!(
            "crawled {} page{} on {} site{} in the last {} minute{}",
            tally.scanned,
            plural(tally.scanned),
            sites,
            plural(sites),
            minutes,
            plural(minutes),
        );
        if tally.retries > 0 {
            line.push_str(&format!(
                ", {} request{} failed and will be retried",
                tally.retries,
                plural(tally.retries)
            ));
        }
        if held_back > 0 {
            line.push_str(&format!(
                ", {} request{} waited for the limit per IP address",
                held_back,
                plural(held_back)
            ));
        }
        Some(line)
    }
}

#[derive(Debug, Default)]
struct Shared {
    /// Signals the supervisor that sites or pages changed.
    changed: Notify,
    tally: Mutex<Tally>,
    /// Site id -> the page being fetched.
    fetching: Mutex<HashMap<i64, CurrentPage>>,
}

/// The connection between the API and the crawler. Cheap to clone. It works
/// without a running crawler, which is what the API tests use.
#[derive(Debug, Clone, Default)]
pub struct CrawlerHandle {
    shared: Arc<Shared>,
}

impl CrawlerHandle {
    pub fn new() -> Self {
        Self::default()
    }

    /// Tells the crawler that sites or pages changed (created, deleted,
    /// stopped, started, rescheduled), so it reacts at once.
    pub fn wake(&self) {
        self.shared.changed.notify_one();
    }

    /// Counts a scan for the periodic summary in the log.
    pub(crate) fn count(&self, site_id: i64, outcome: &ScanOutcome) {
        self.tally().record(site_id, outcome);
    }

    fn tally(&self) -> std::sync::MutexGuard<'_, Tally> {
        // The tally stays usable even if a thread panicked while holding it.
        self.shared
            .tally
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The page a site is fetching right now.
    pub fn current_page(&self, site_id: i64) -> Option<CurrentPage> {
        self.fetching().get(&site_id).cloned()
    }

    /// Ids of all pages being fetched right now.
    pub fn fetching_page_ids(&self) -> Vec<i64> {
        self.fetching().values().map(|p| p.page_id).collect()
    }

    /// Marks a page as being fetched until the returned guard is dropped.
    pub(crate) fn mark_fetching(&self, site_id: i64, page: &PageRow) -> FetchingGuard {
        self.fetching().insert(
            site_id,
            CurrentPage {
                page_id: page.id,
                path: page.path.clone(),
            },
        );
        FetchingGuard {
            handle: self.clone(),
            site_id,
        }
    }

    fn fetching(&self) -> std::sync::MutexGuard<'_, HashMap<i64, CurrentPage>> {
        self.shared
            .fetching
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Clears a site's "fetching" mark when dropped, also when the worker is aborted.
#[derive(Debug)]
pub(crate) struct FetchingGuard {
    handle: CrawlerHandle,
    site_id: i64,
}

impl Drop for FetchingGuard {
    fn drop(&mut self) {
        self.handle.fetching().remove(&self.site_id);
    }
}

struct Worker {
    task: AbortHandle,
    wake: Arc<Notify>,
}

/// Owns the site workers.
pub struct Crawler {
    ctx: ScanContext,
    handle: CrawlerHandle,
}

impl Crawler {
    pub fn new(db: SqlitePool, config: &Config, handle: CrawlerHandle) -> anyhow::Result<Self> {
        Ok(Self {
            ctx: ScanContext {
                db,
                fetcher: Arc::new(Fetcher::new(config)?),
                rescan_after_s: config.rescan_after_h * 3600,
            },
            handle,
        })
    }

    /// Runs until the future is dropped; all workers stop with it, and
    /// requests in flight are aborted.
    pub async fn run(self) {
        // Dropping the set aborts every worker.
        let mut tasks = JoinSet::new();
        let mut workers: HashMap<i64, Worker> = HashMap::new();

        let mut summary = tokio::time::interval(SUMMARY_EVERY);
        summary.tick().await; // the first tick is immediate

        loop {
            self.reconcile(&mut tasks, &mut workers).await;

            tokio::select! {
                () = self.handle.shared.changed.notified() => {}
                () = tokio::time::sleep(RECONCILE_EVERY) => {}
                _ = summary.tick() => {
                    let held_back = self.ctx.fetcher.take_held_back();
                    let line = self
                        .handle
                        .tally()
                        .summary(SUMMARY_EVERY.as_secs() / 60, held_back);
                    if let Some(line) = line {
                        tracing::info!("{line}");
                    }
                }
            }
            // Collect workers that have ended, so the set doesn't grow.
            while tasks.try_join_next().is_some() {}
        }
    }

    /// Starts workers for crawlable sites that have none, stops those of
    /// stopped or deleted sites, and wakes the rest so they see changes.
    async fn reconcile(&self, tasks: &mut JoinSet<()>, workers: &mut HashMap<i64, Worker>) {
        let crawlable = match db::sites::crawlable_ids(&self.ctx.db).await {
            Ok(ids) => ids,
            Err(err) => {
                tracing::error!(error = ?err, "cannot list sites");
                return;
            }
        };

        workers.retain(|site_id, worker| {
            if worker.task.is_finished() {
                return false;
            }
            if crawlable.contains(site_id) {
                worker.wake.notify_one();
                true
            } else {
                // Stopped or deleted: abort, including a request in flight.
                worker.task.abort();
                tracing::info!(site_id, "crawl stopped");
                false
            }
        });

        for site_id in crawlable {
            if workers.contains_key(&site_id) {
                continue;
            }
            let wake = Arc::new(Notify::new());
            let task = tasks.spawn(worker::run(
                self.ctx.clone(),
                self.handle.clone(),
                site_id,
                wake.clone(),
            ));
            workers.insert(site_id, Worker { task, wake });
            tracing::info!(site_id, "crawl started");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quiet_period_has_no_summary() {
        assert_eq!(Tally::default().summary(5, 0), None);
    }

    #[test]
    fn the_summary_counts_pages_sites_and_retries() {
        let mut tally = Tally::default();
        tally.record(1, &ScanOutcome::Finished);
        tally.record(1, &ScanOutcome::Finished);
        tally.record(2, &ScanOutcome::Finished);
        assert_eq!(
            tally.summary(5, 0).as_deref(),
            Some("crawled 3 pages on 2 sites in the last 5 minutes")
        );
        // Counting starts over with every summary.
        assert_eq!(tally.summary(5, 0), None);

        tally.record(7, &ScanOutcome::Retry { at: 0 });
        assert_eq!(
            tally.summary(1, 2).as_deref(),
            Some(
                "crawled 0 pages on 1 site in the last 1 minute, \
                 1 request failed and will be retried, \
                 2 requests waited for the limit per IP address"
            )
        );
    }
}
