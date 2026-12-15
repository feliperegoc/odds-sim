//! Operations HTTP: health (ready once the replay caught up), stats and a match's state.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::book::{Book, MatchView};

#[derive(Debug, Default)]
pub struct Counters {
    pub state_messages: AtomicU64,
    pub decode_errors: AtomicU64,
    pub evicted_matches: AtomicU64,
}

#[derive(Debug, Default)]
pub struct Shared {
    pub book: Mutex<Book>,
    pub ready: AtomicBool,
    pub counters: Counters,
}

pub fn stats_value(shared: &Shared) -> Value {
    json!({
        "ready": shared.ready.load(Ordering::Relaxed),
        "matches": shared.book.lock().expect("book lock").len(),
        "state_messages": shared.counters.state_messages.load(Ordering::Relaxed),
        "decode_errors": shared.counters.decode_errors.load(Ordering::Relaxed),
        "evicted_matches": shared.counters.evicted_matches.load(Ordering::Relaxed),
    })
}

async fn health(State(shared): State<Arc<Shared>>) -> (StatusCode, Json<Value>) {
    let ready = shared.ready.load(Ordering::Relaxed);
    let code = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(json!({ "status": "ok", "ready": ready })))
}

async fn stats(State(shared): State<Arc<Shared>>) -> Json<Value> {
    Json(stats_value(&shared))
}

async fn match_view(
    State(shared): State<Arc<Shared>>,
    Path(match_id): Path<String>,
) -> Result<Json<MatchView>, StatusCode> {
    shared
        .book
        .lock()
        .expect("book lock")
        .view(&match_id)
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

pub fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/stats", get(stats))
        .route("/internal/matches/{match_id}", get(match_view))
        .with_state(shared)
}
