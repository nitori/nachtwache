//! Shared application state.

use std::sync::Arc;

use sqlx::SqlitePool;

use crate::config::Config;
use crate::db;

/// What every request handler (and later the crawler) has access to.
#[derive(Debug, Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub config: Arc<Config>,
}

impl AppState {
    /// Opens the database, applies pending migrations and builds the state.
    pub async fn new(config: Config) -> anyhow::Result<Self> {
        let db = db::connect(&config.database_path()).await?;
        Ok(Self {
            db,
            config: Arc::new(config),
        })
    }
}
