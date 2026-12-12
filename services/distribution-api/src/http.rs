//! Public REST, described by the OpenAPI document generated from this code ([`ApiDoc`],
//! versioned in `docs/api/openapi.json`): `GET /fixtures`.
//!
//! Operations, not in the public document: `GET /health`, `GET /stats` and
//! `GET /internal/books/{match_id}` (the book of one match in the `odds:book:` layout, to
//! compare it with the engine's in Valkey).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::OpenApi;

use crate::feed::{Books, FeedStatus};
use crate::fixtures::{Fixture, FixtureStatus};

#[derive(Clone)]
pub struct AppState {
    pub books: Books,
    pub status: Arc<FeedStatus>,
}

/// The public REST API, as published in `docs/api/openapi.json`.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "odds-sim distribution API",
        description = "Live odds for sportsbooks (simulated data). ADR 0011."
    ),
    paths(fixtures),
    components(schemas(FixtureList, Fixture, FixtureStatus))
)]
pub struct ApiDoc;

/// Response of `GET /fixtures`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct FixtureList {
    pub fixtures: Vec<Fixture>,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct FixtureQuery {
    /// Only fixtures with this status.
    pub status: Option<FixtureStatus>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/stats", get(stats))
        .route("/fixtures", get(fixtures))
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
    let book = state.books.live.read().expect("book lock");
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
        "fixtures": state.books.fixtures.read().expect("fixtures lock").len(),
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
        .books
        .live
        .read()
        .expect("book lock")
        .stored(&match_id)
        .ok_or(StatusCode::NOT_FOUND)?;
    let fields: BTreeMap<String, String> = stored.encode().into_iter().collect();
    Ok(Json(json!({ "match_id": match_id, "fields": fields })))
}

/// Matches the API knows, with teams, score and clock, sorted by match id.
#[utoipa::path(
    get,
    path = "/fixtures",
    params(FixtureQuery),
    responses((status = 200, description = "Known matches", body = FixtureList))
)]
async fn fixtures(
    State(state): State<AppState>,
    Query(query): Query<FixtureQuery>,
) -> Json<FixtureList> {
    let fixtures = state
        .books
        .fixtures
        .read()
        .expect("fixtures lock")
        .list(query.status);
    Json(FixtureList { fixtures })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/api/openapi.json");

    /// The versioned document must match the code; regenerate with `make openapi`.
    #[test]
    fn openapi_document_is_up_to_date() {
        let generated = ApiDoc::openapi().to_pretty_json().expect("serializable") + "\n";
        if std::env::var_os("UPDATE_OPENAPI").is_some() {
            std::fs::create_dir_all(std::path::Path::new(DOCUMENT).parent().unwrap()).unwrap();
            std::fs::write(DOCUMENT, &generated).unwrap();
        }
        let versioned = std::fs::read_to_string(DOCUMENT).unwrap_or_default();
        assert!(
            versioned == generated,
            "docs/api/openapi.json is stale: run make openapi"
        );
    }
}
