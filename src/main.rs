use std::io::IsTerminal;

use anyhow::Context;
use nachtwache::api;
use nachtwache::app::AppState;
use nachtwache::config::Config;
use nachtwache::crawl::Crawler;
use nachtwache::dns;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Colours only for a terminal: a container's log collector would show
    // the escape codes as garbage. `NO_COLOR` switches them off anywhere.
    let colours = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    tracing_subscriber::fmt()
        .with_ansi(colours)
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("nachtwache=info,tower_http=info")),
        )
        .init();

    let config = Config::load()?;
    let addr = config.bind_addr()?;
    let state = AppState::new(config).await?;
    let pool = state.db.clone();

    let crawler = Crawler::new(pool.clone(), &state.config, state.crawler.clone())?;
    let crawler = tokio::spawn(crawler.run());
    let dns = tokio::spawn(dns::run(pool.clone(), state.dns.clone()));

    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("cannot listen on {addr}"))?;
    tracing::info!(%addr, "nachtwache is listening");

    axum::serve(listener, api::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("server error")?;

    // Stops all site workers; requests in flight are aborted and the pages
    // they were for stay due.
    crawler.abort();
    dns.abort();
    let _ = crawler.await;
    let _ = dns.await;
    pool.close().await;
    tracing::info!("stopped");
    Ok(())
}

/// Resolves on ctrl-c or, on unix, SIGTERM (what container platforms send).
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(error = ?err, "cannot listen for ctrl-c");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                tracing::error!(error = ?err, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutting down");
}
