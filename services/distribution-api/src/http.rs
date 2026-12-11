//! `GET /health`, `GET /stats` and `GET /internal/books/{match_id}` (the book of one match in
//! the `odds:book:` layout, to compare it with the engine's in Valkey).

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use odds_book::live::LiveBook;
use serde_json::{Value, json};

use crate::feed::FeedStatus;

#[derive(Clone)]
pub struct AppState {
    pub book: Arc<RwLock<LiveBook>>,
    pub status: Arc<FeedStatus>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/stats", get(stats))
        .route("/internal/books/{match_id}", get(match_book))
        .with_state(state)
}

async fn health(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    let ready = state.status.ready.load(Ordering::Acquire);
    let code = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        code,
        Json(json!({ "status": if ready { "ok" } else { "starting" }, "ready": ready })),
    )
}

pub fn stats_value(state: &AppState) -> Value {
    let book = state.book.read().expect("book lock");
    let c = book.counters;
    let s = &state.status;
    json!({
        "feed": {
            "ready": s.ready.load(Ordering::Relaxed),
            "reconciled": s.reconciled.load(Ordering::Relaxed),
            "loaded_matches": s.loaded_matches.load(Ordering::Relaxed),
            "bad_books": s.bad_books.load(Ordering::Relaxed),
            "messages": s.messages.load(Ordering::Relaxed),
            "decode_errors": s.decode_errors.load(Ordering::Relaxed),
        },
        "book": {
            "matches": book.len(),
            "valid_matches": book.valid_match_ids().len(),
            "snapshots": c.snapshots,
            "deltas": c.deltas,
            "stale": c.stale,
            "gaps": c.gaps,
            "ignored": c.ignored,
            "states": c.states,
        },
    })
}

async fn stats(State(state): State<AppState>) -> Json<Value> {
    Json(stats_value(&state))
}

async fn match_book(
    State(state): State<AppState>,
    Path(match_id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let stored = state
        .book
        .read()
        .expect("book lock")
        .stored(&match_id)
        .ok_or(StatusCode::NOT_FOUND)?;
    let fields: BTreeMap<String, String> = stored.encode().into_iter().collect();
    Ok(Json(json!({ "match_id": match_id, "fields": fields })))
}
