use std::io::IsTerminal;

use anyhow::Context;
use nachtwache::api;
use nachtwache::app::AppState;
use nachtwache::config::Config;
use nachtwache::crawl::Crawler;
use nachtwache::dns;
use nachtwache::report;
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
    let reports = tokio::spawn(report::run(pool.clone(), state.config.clone()));

    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("cannot listen on {addr}"))?;
    // As a URL, so a terminal makes it a link. "Every address" is no address
    // to open; this machine is one of them.
    let mut url_addr = addr;
    if url_addr.ip().is_unspecified() {
        url_addr.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
    }
    tracing::info!("nachtwache is listening on http://{url_addr}/");

    axum::serve(listener, api::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("server error")?;

    // Stops all site workers; requests in flight are aborted and the pages
    // they were for stay due.
    crawler.abort();
    dns.abort();
    reports.abort();
    let _ = crawler.await;
    let _ = dns.await;
    let _ = reports.await;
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
