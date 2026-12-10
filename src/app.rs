//! Shared application state.

use std::sync::Arc;

use sqlx::SqlitePool;
use tokio::sync::Notify;

use crate::config::Config;
use crate::crawl::CrawlerHandle;
use crate::db;

/// What every request handler has access to.
#[derive(Debug, Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub config: Arc<Config>,
    /// Tells the crawler about changes and knows what it is fetching.
    pub crawler: CrawlerHandle,
    /// Wakes the task that looks up DNS records (see [`crate::dns::run`]).
    pub dns: Arc<Notify>,
}

impl AppState {
    /// Opens the database, applies pending migrations and builds the state.
    /// The crawler itself is started separately (see `main.rs`).
    pub async fn new(config: Config) -> anyhow::Result<Self> {
        let db = db::connect(&config.database_path()).await?;
        Ok(Self {
            db,
            config: Arc::new(config),
            crawler: CrawlerHandle::new(),
            dns: Arc::new(Notify::new()),
        })
    }
}
