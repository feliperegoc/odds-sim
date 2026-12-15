//! Risk and settlement service (ADR 0012).

use std::sync::Arc;

use anyhow::Context;
use risk_settlement::config::RiskConfig;
use risk_settlement::http::{Shared, router, stats_value};
use risk_settlement::kafka;
use risk_settlement::store::Store;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let config = RiskConfig::load().context("invalid RISK_* configuration")?;
    tracing::info!(config = ?config.redacted(), "starting risk-settlement");

    let shared = Arc::new(Shared::default());
    let store = Arc::new(Store::new(&config.postgres_url));
    let listener = tokio::net::TcpListener::bind(&config.http_addr)
        .await
        .context("binding http address")?;
    let http_shared = Arc::clone(&shared);
    tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, router(http_shared)).await {
            tracing::error!(%error, "http server stopped");
        }
    });
    let reporter_shared = Arc::clone(&shared);
    let every = std::time::Duration::from_secs(config.stats_log_secs.max(1));
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(every);
        loop {
            ticker.tick().await;
            tracing::info!(stats = %stats_value(&reporter_shared), "risk stats");
        }
    });

    // The process lives as long as the consumer loop: on error it exits so the restart
    // policy retries (occurrence 38).
    let rows = kafka::spawn_row_writer(store);
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        result = kafka::run(config, shared, rows) => {
            if let Err(error) = &result {
                tracing::error!(error = format!("{error:#}"), "consumer loop stopped");
            }
            result
        }
        _ = tokio::signal::ctrl_c() => Ok(()),
        _ = sigterm.recv() => Ok(()),
    }
}
