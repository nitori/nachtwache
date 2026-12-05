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

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sqlx::SqlitePool;
use tokio::sync::Notify;
use tokio::task::{AbortHandle, JoinSet};

use crate::config::Config;
use crate::db;
use crate::db::pages::PageRow;
use fetch::Fetcher;
use scan::ScanContext;

/// How often the supervisor compares workers and sites without being asked.
const RECONCILE_EVERY: Duration = Duration::from_secs(30);

/// The page a site's worker is fetching right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentPage {
    pub page_id: i64,
    pub path: String,
}

#[derive(Debug, Default)]
struct Shared {
    /// Signals the supervisor that sites or pages changed.
    changed: Notify,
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

        loop {
            self.reconcile(&mut tasks, &mut workers).await;

            tokio::select! {
                () = self.handle.shared.changed.notified() => {}
                () = tokio::time::sleep(RECONCILE_EVERY) => {}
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
