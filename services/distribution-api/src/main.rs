//! distribution-api binary: wires configuration, HTTP and the feed thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use anyhow::Context as _;
use distribution_api::config::ApiConfig;
use distribution_api::feed::{self, FeedStatus};
use distribution_api::http::{AppState, router, stats_value};
use odds_book::live::LiveBook;
use tracing_subscriber::EnvFilter;

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let config = ApiConfig::load().context("invalid API_* configuration")?;
    tracing::info!(?config, "starting distribution api");

    let state = AppState {
        book: Arc::new(RwLock::new(LiveBook::default())),
        status: Arc::new(FeedStatus::default()),
    };
    let listener = tokio::net::TcpListener::bind(&config.http_addr)
        .await
        .context("binding http address")?;
    let http_state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, router(http_state)).await {
            tracing::error!(%error, "http server stopped");
        }
    });

    let stop = Arc::new(AtomicBool::new(false));
    let feed_thread = {
        let (config, book, status, stop) = (
            config.clone(),
            Arc::clone(&state.book),
            Arc::clone(&state.status),
            Arc::clone(&stop),
        );
        std::thread::Builder::new()
            .name("feed".into())
            .spawn(move || feed::run(&config, &book, &status, &stop))?
    };

    let reporter = {
        let state = state.clone();
        let every = std::time::Duration::from_secs(config.stats_log_secs.max(1));
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(every);
            loop {
                ticker.tick().await;
                tracing::info!(stats = %stats_value(&state), "api stats");
            }
        })
    };

    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        _ = sigterm.recv() => {},
    }
    stop.store(true, Ordering::Relaxed);
    reporter.abort();
    match tokio::task::spawn_blocking(move || feed_thread.join()).await {
        Ok(Ok(Ok(()))) => Ok(()),
        Ok(Ok(Err(error))) => Err(error),
        _ => anyhow::bail!("feed thread panicked"),
    }
}
