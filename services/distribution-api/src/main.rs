//! distribution-api binary: wires configuration, HTTP and the feed thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Context as _;
use distribution_api::auth::TokenIssuer;
use distribution_api::clients::ClientStore;
use distribution_api::config::ApiConfig;
use distribution_api::feed::{self, Books, FeedStatus};
use distribution_api::http::{AppState, router, stats_value};
use distribution_api::latency::Latency;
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
    tracing::info!(config = ?config.redacted(), "starting distribution api");

    let issuer = if config.jwt_private_key.is_empty() {
        tracing::warn!(
            "API_JWT_PRIVATE_KEY not set: ephemeral signing key, tokens die with the process"
        );
        TokenIssuer::ephemeral(config.token_ttl_s)?
    } else {
        TokenIssuer::from_pem(&config.jwt_private_key, config.token_ttl_s)?
    };
    let books = Books::new(config.event_buffer);
    let hub = Arc::new(distribution_api::ws::ProfileHub::new(
        books.events.clone(),
        config.ws_queue,
    ));
    let state = AppState {
        books,
        status: Arc::new(FeedStatus::default()),
        issuer: Arc::new(issuer),
        clients: Arc::new(ClientStore::new(
            &config.postgres_url,
            std::time::Duration::from_millis(config.client_cache_ttl_ms),
        )),
        min_odds: config.min_odds,
        hub,
        heartbeat: std::time::Duration::from_millis(config.heartbeat_ms.max(100)),
        latency: Arc::new(if config.otlp_endpoint.is_empty() {
            Latency::local()
        } else {
            Latency::with_otlp(&config.otlp_endpoint, config.telemetry_export_ms)?
        }),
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
        let (config, books, status, stop) = (
            config.clone(),
            state.books.clone(),
            Arc::clone(&state.status),
            Arc::clone(&stop),
        );
        std::thread::Builder::new()
            .name("feed".into())
            .spawn(move || feed::run(&config, &books, &status, &stop))?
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
