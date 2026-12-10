//! `GET /health`, `GET /stats` and `POST /stats/reset` (clears the latency histograms).

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::kafka::EngineStatus;
use crate::sinks::SinkCounters;
use crate::telemetry::Telemetry;

#[derive(Clone)]
pub struct AppState {
    pub telemetry: Arc<Telemetry>,
    pub status: Arc<Mutex<EngineStatus>>,
    pub sinks: Arc<SinkCounters>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/stats", get(stats))
        .route("/stats/reset", post(reset))
        .with_state(state)
}

async fn health(State(state): State<AppState>) -> Json<Value> {
    let model = state
        .status
        .lock()
        .ok()
        .and_then(|s| s.model_version.clone());
    Json(json!({ "status": "ok", "model_version": model }))
}

pub fn stats_value(state: &AppState) -> Value {
    let status = state.status.lock().map(|s| s.clone()).unwrap_or_default();
    json!({
        "engine": status,
        "latency": state.telemetry.report(),
        "sinks": {
            "dropped": state.sinks.dropped.load(Ordering::Relaxed),
            "valkey_writes": state.sinks.valkey_writes.load(Ordering::Relaxed),
            "valkey_errors": state.sinks.valkey_errors.load(Ordering::Relaxed),
            "history_rows": state.sinks.history_rows.load(Ordering::Relaxed),
            "history_errors": state.sinks.history_errors.load(Ordering::Relaxed),
        },
    })
}

async fn stats(State(state): State<AppState>) -> Json<Value> {
    Json(stats_value(&state))
}

async fn reset(State(state): State<AppState>) -> Json<Value> {
    state.telemetry.reset();
    Json(json!({ "reset": true }))
}
