//! pricing-engine binary: wires configuration, telemetry, sinks, HTTP and the pricing thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Context as _;
use pricing_engine::config::EngineConfig;
use pricing_engine::http::{AppState, router, stats_value};
use pricing_engine::kafka::{self, EngineStatus};
use pricing_engine::{sinks, telemetry::Telemetry};
use tracing_subscriber::EnvFilter;

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let config = EngineConfig::load().context("invalid ENGINE_* configuration")?;
    tracing::info!(?config, "starting pricing engine");

    let telemetry = Arc::new(if config.otlp_endpoint.is_empty() {
        Telemetry::local()
    } else {
        Telemetry::with_otlp(&config.otlp_endpoint, config.telemetry_export_ms)?
    });
    let sink = sinks::spawn(&config);
    let status = Arc::new(Mutex::new(EngineStatus::default()));
    let state = AppState {
        telemetry: Arc::clone(&telemetry),
        status: Arc::clone(&status),
        sinks: Arc::clone(&sink.counters),
    };

    let listener = tokio::net::TcpListener::bind(&config.http_addr)
        .await
        .context("binding http address")?;
    tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, router(state)).await {
            tracing::error!(%error, "http server stopped");
        }
    });

    let stop = Arc::new(AtomicBool::new(false));
    let pricing_thread = {
        let (config, telemetry, sink, status, stop) = (
            config.clone(),
            Arc::clone(&telemetry),
            sink.clone(),
            Arc::clone(&status),
            Arc::clone(&stop),
        );
        std::thread::Builder::new()
            .name("pricing".into())
            .spawn(move || kafka::run(&config, &telemetry, &sink, &status, &stop))?
    };

    let reporter = {
        let state = AppState {
            telemetry: Arc::clone(&telemetry),
            status: Arc::clone(&status),
            sinks: Arc::clone(&sink.counters),
        };
        let every = std::time::Duration::from_secs(config.stats_log_secs.max(1));
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(every);
            loop {
                ticker.tick().await;
                tracing::info!(stats = %stats_value(&state), "engine stats");
            }
        })
    };

    // The process lives as long as the pricing thread: if it dies (e.g. the broker was not up
    // yet), exit with its error so the restart policy retries instead of serving a healthy,
    // idle engine.
    let mut pricing = tokio::task::spawn_blocking(move || pricing_thread.join());
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let result = tokio::select! {
        _ = tokio::signal::ctrl_c() => None,
        _ = sigterm.recv() => None,
        ended = &mut pricing => Some(ended),
    };
    stop.store(true, Ordering::Relaxed);
    reporter.abort();
    let result = match result {
        Some(ended) => ended,
        None => pricing.await,
    };
    if let Ok(Ok(Err(error))) = &result {
        tracing::error!(error = format!("{error:#}"), "pricing thread stopped");
    }
    let final_state = AppState {
        telemetry: Arc::clone(&telemetry),
        status,
        sinks: sink.counters,
    };
    println!("{}", serde_json::to_string(&stats_value(&final_state))?);
    telemetry.shutdown();
    match result {
        Ok(Ok(Ok(()))) => Ok(()),
        Ok(Ok(Err(error))) => Err(error),
        _ => anyhow::bail!("pricing thread panicked"),
    }
}
