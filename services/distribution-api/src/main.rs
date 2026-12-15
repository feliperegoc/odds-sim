//! distribution-api binary: wires configuration, HTTP and the feed thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Context as _;
use axum::serve::ListenerExt as _;
use distribution_api::auth::TokenIssuer;
use distribution_api::clients::ClientStore;
use distribution_api::config::ApiConfig;
use distribution_api::feed::{self, Books, FeedStatus};
use distribution_api::http::{AppState, router, stats_value};
use distribution_api::latency::Latency;
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let config = ApiConfig::load().context("invalid API_* configuration")?;
    // Every frame is written once per socket: the fan-out spreads over these threads.
    let workers = if config.worker_threads == 0 {
        std::thread::available_parallelism().map_or(2, std::num::NonZero::get)
    } else {
        config.worker_threads
    }
    .max(2);
    tracing::info!(config = ?config.redacted(), workers, "starting distribution api");
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .context("building the runtime")?
        .block_on(serve(config))
}

async fn serve(config: ApiConfig) -> anyhow::Result<()> {
    let issuer = if config.jwt_private_key.is_empty() {
        tracing::warn!(
            "API_JWT_PRIVATE_KEY not set: ephemeral signing key, tokens die with the process"
        );
        TokenIssuer::ephemeral(config.token_ttl_s)?
    } else {
        TokenIssuer::from_pem(&config.jwt_private_key, config.token_ttl_s)?
    };
    let books = Books::new(config.event_buffer);
    let latency = Arc::new(if config.otlp_endpoint.is_empty() {
        Latency::local()
    } else {
        Latency::with_otlp(&config.otlp_endpoint, config.telemetry_export_ms)?
    });
    let hub = Arc::new(distribution_api::ws::ProfileHub::new(
        books.events.clone(),
        config.ws_queue,
        Arc::clone(&latency),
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
        latency,
        ws_limits: distribution_api::ws::WsLimits {
            read_buffer: config.ws_read_buffer_bytes,
            max_write_buffer: config.ws_max_write_buffer_bytes,
            max_client_message: config.ws_max_client_message_bytes,
        },
    };
    // TCP_NODELAY on every accepted socket: a small frame must not wait for the ACK of the
    // previous one (Nagle plus delayed ACK adds up to ~40 ms to a WebSocket frame).
    let listener = tokio::net::TcpListener::bind(&config.http_addr)
        .await
        .context("binding http address")?
        .tap_io(|tcp| {
            if let Err(error) = tcp.set_nodelay(true) {
                tracing::warn!(%error, "could not set TCP_NODELAY");
            }
        });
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

    // The process lives as long as the feed thread: if it dies (e.g. the broker was not up
    // yet), exit with its error so the restart policy retries instead of answering 503.
    let mut feed = tokio::task::spawn_blocking(move || feed_thread.join());
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let ended = tokio::select! {
        _ = tokio::signal::ctrl_c() => None,
        _ = sigterm.recv() => None,
        ended = &mut feed => Some(ended),
    };
    stop.store(true, Ordering::Relaxed);
    reporter.abort();
    let result = match ended {
        Some(ended) => ended,
        None => feed.await,
    };
    if let Ok(Ok(Err(error))) = &result {
        tracing::error!(error = format!("{error:#}"), "feed thread stopped");
    }
    match result {
        Ok(Ok(Ok(()))) => Ok(()),
        Ok(Ok(Err(error))) => Err(error),
        _ => anyhow::bail!("feed thread panicked"),
    }
}
