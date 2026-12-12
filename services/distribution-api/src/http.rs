//! Public REST, described by the OpenAPI document generated from this code ([`ApiDoc`],
//! versioned in `docs/api/openapi.json`): `POST /oauth/token`, `GET /.well-known/jwks.json`,
//! `GET /fixtures`, `GET /markets` and `GET /clients/{client_id}/config`.
//!
//! Operations, not in the public document: `GET /health`, `GET /stats` and
//! `GET /internal/books/{match_id}` (the book of one match in the `odds:book:` layout, to
//! compare it with the engine's in Valkey).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::extract::{FromRef, FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use odds_book::live::LiveMatch;
use odds_proto::v1::{ClientMatchSnapshot, ClientSelection, MarketState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::OpenApi;

use crate::auth::{AccessToken, Claims, TokenIssuer, verify_secret};
use crate::clients::{ClientConfig, ClientStore};
use crate::feed::{Books, FeedStatus};
use crate::fixtures::{Fixture, FixtureStatus};
use crate::margin::{ClientMargin, group_by_market, price_market};

#[derive(Clone)]
pub struct AppState {
    pub books: Books,
    pub status: Arc<FeedStatus>,
    pub issuer: Arc<TokenIssuer>,
    pub clients: Arc<ClientStore>,
    pub min_odds: f64,
}

/// The public REST API, as published in `docs/api/openapi.json`.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "odds-sim distribution API",
        description = "Live odds for sportsbooks (simulated data). ADR 0011."
    ),
    paths(token, fixtures, markets, client_config),
    components(schemas(
        FixtureList, Fixture, FixtureStatus, AccessToken, TokenRequest, OAuthError,
        ClientConfig, MatchSnapshotJson, SelectionJson, MarketKeyJson
    )),
    modifiers(&BearerAuth)
)]
pub struct ApiDoc;

struct BearerAuth;

impl utoipa::Modify for BearerAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
        let scheme = HttpBuilder::new()
            .scheme(HttpAuthScheme::Bearer)
            .bearer_format("JWT")
            .build();
        openapi
            .components
            .get_or_insert_with(Default::default)
            .add_security_scheme("bearer", SecurityScheme::Http(scheme));
    }
}

/// OAuth2 error body (RFC 6749, section 5.2).
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct OAuthError {
    pub error: String,
}

fn oauth_error(status: StatusCode, error: &str) -> Response {
    (
        status,
        Json(OAuthError {
            error: error.to_owned(),
        }),
    )
        .into_response()
}

/// Form of `POST /oauth/token`; the client may authenticate with HTTP Basic instead.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct TokenRequest {
    /// Must be `client_credentials`.
    pub grant_type: String,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
}

/// Canonical Protobuf JSON of `oddsim.v1.ClientMatchSnapshot` (the same body as the WebSocket
/// snapshot). Documentation mirror; a test keeps it equal to the real serialization.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MatchSnapshotJson {
    pub match_id: String,
    /// uint64 as a decimal string (Protobuf JSON mapping).
    pub sequence: String,
    /// `MARKET_STATE_OPEN`, `MARKET_STATE_SUSPENDED`, ...
    pub state: String,
    pub selections: Vec<SelectionJson>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SelectionJson {
    pub market: MarketKeyJson,
    pub selection_id: String,
    /// Decimal odds after this client's margin.
    pub odds: f64,
    pub state: String,
    /// Omitted when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub withdrawn: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MarketKeyJson {
    pub match_id: String,
    /// `MARKET_TYPE_MATCH_RESULT`, ...
    pub market_type: String,
    /// Omitted when 0.
    #[serde(skip_serializing_if = "is_zero")]
    #[schema(required = false)]
    pub line: f64,
    /// Omitted when empty.
    #[serde(skip_serializing_if = "String::is_empty")]
    #[schema(required = false)]
    pub player_id: String,
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

/// The client behind a valid bearer token.
pub struct Authenticated(pub Claims);

impl<S> FromRequestParts<S> for Authenticated
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let state = AppState::from_ref(state);
        let token = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .ok_or_else(|| oauth_error(StatusCode::UNAUTHORIZED, "invalid_token"))?;
        state
            .issuer
            .verify(token, now_s())
            .map(Authenticated)
            .map_err(|_| oauth_error(StatusCode::UNAUTHORIZED, "invalid_token"))
    }
}

fn now_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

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
        .route("/oauth/token", post(token))
        .route("/.well-known/jwks.json", get(jwks))
        .route("/fixtures", get(fixtures))
        .route("/markets", get(markets))
        .route("/clients/{client_id}/config", get(client_config))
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

fn basic_credentials(headers: &HeaderMap) -> Option<(String, String)> {
    let encoded = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Basic ")?;
    let decoded = String::from_utf8(STANDARD.decode(encoded).ok()?).ok()?;
    let (id, secret) = decoded.split_once(':')?;
    Some((id.to_owned(), secret.to_owned()))
}

/// OAuth2 client credentials grant: a short-lived bearer token for a client.
#[utoipa::path(
    post,
    path = "/oauth/token",
    request_body(content = TokenRequest, content_type = "application/x-www-form-urlencoded"),
    responses(
        (status = 200, description = "Access token", body = AccessToken),
        (status = 400, description = "Unsupported grant type", body = OAuthError),
        (status = 401, description = "Unknown client or wrong secret", body = OAuthError)
    )
)]
async fn token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<TokenRequest>,
) -> Response {
    if form.grant_type != "client_credentials" {
        return oauth_error(StatusCode::BAD_REQUEST, "unsupported_grant_type");
    }
    let Some((id, secret)) = basic_credentials(&headers)
        .or_else(|| Some((form.client_id.clone()?, form.client_secret.clone()?)))
    else {
        return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client");
    };
    let record = match state.clients.get(&id).await {
        Ok(record) => record,
        Err(error) => {
            tracing::error!(%error, "loading client");
            return oauth_error(StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable");
        }
    };
    let Some(hash) = record.as_ref().and_then(|r| r.secret_hash.clone()) else {
        return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client");
    };
    // Argon2 is deliberately slow: keep it off the async workers.
    let valid = tokio::task::spawn_blocking(move || verify_secret(&hash, &secret))
        .await
        .unwrap_or(false);
    if !valid {
        return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client");
    }
    match state.issuer.issue(&id, now_s()) {
        Ok(token) => (StatusCode::OK, Json(token)).into_response(),
        Err(error) => {
            tracing::error!(%error, "signing token");
            oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error")
        }
    }
}

async fn jwks(State(state): State<AppState>) -> Json<Value> {
    Json(state.issuer.jwks())
}

/// Commercial settings of the calling client (only its own).
#[utoipa::path(
    get,
    path = "/clients/{client_id}/config",
    params(("client_id" = String, Path, description = "The caller's client id")),
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Client settings", body = ClientConfig),
        (status = 401, description = "Missing or invalid token", body = OAuthError),
        (status = 403, description = "Another client's settings")
    )
)]
async fn client_config(
    State(state): State<AppState>,
    Authenticated(claims): Authenticated,
    Path(client_id): Path<String>,
) -> Result<Json<ClientConfig>, StatusCode> {
    if claims.sub != client_id {
        return Err(StatusCode::FORBIDDEN);
    }
    match state.clients.get(&client_id).await {
        Ok(Some(record)) => Ok(Json(record.config.clone())),
        Ok(None) => Err(StatusCode::NOT_FOUND),
        Err(_) => Err(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MarketsQuery {
    pub match_id: String,
}

/// Current odds of one match for the calling client: its margin, method and catalog.
#[utoipa::path(
    get,
    path = "/markets",
    params(MarketsQuery),
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Snapshot of the match for this client", body = MatchSnapshotJson),
        (status = 401, description = "Missing or invalid token", body = OAuthError),
        (status = 404, description = "Unknown match or not served (gap until the next snapshot)")
    )
)]
async fn markets(
    State(state): State<AppState>,
    Authenticated(claims): Authenticated,
    Query(query): Query<MarketsQuery>,
) -> Result<Json<Value>, StatusCode> {
    let client = match state.clients.get(&claims.sub).await {
        Ok(Some(record)) => record,
        Ok(None) => return Err(StatusCode::UNAUTHORIZED),
        Err(_) => return Err(StatusCode::SERVICE_UNAVAILABLE),
    };
    let snapshot = {
        let book = state.books.live.read().expect("book lock");
        let live = book
            .get(&query.match_id)
            .filter(|m| m.valid)
            .ok_or(StatusCode::NOT_FOUND)?;
        client_snapshot(&query.match_id, live, &client.config, state.min_odds)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    };
    serde_json::to_value(&snapshot)
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// State shown to clients: a match without any command yet is open (ocorrência 26).
pub fn client_state(state: i32) -> i32 {
    if state == MarketState::Unspecified as i32 {
        MarketState::Open as i32
    } else {
        state
    }
}

/// The match as one client sees it.
pub fn client_snapshot(
    match_id: &str,
    live: &LiveMatch,
    client: &ClientConfig,
    min_odds: f64,
) -> Result<ClientMatchSnapshot, pricing_core::PricingError> {
    let state = client_state(live.state);
    let margin = ClientMargin::new(client.margin, client.method(), min_odds);
    let offered = live.selections.values().filter(|s| {
        s.market.as_ref().is_some_and(|m| {
            client.offers(
                odds_proto::v1::MarketType::try_from(m.market_type).map_or("", |t| t.as_str_name()),
            )
        })
    });
    let mut selections = Vec::new();
    for market in group_by_market(offered) {
        let quotes = price_market(&market, &margin)?;
        for (selection, quote) in market.iter().zip(quotes) {
            selections.push(ClientSelection {
                market: selection.market.clone(),
                selection_id: selection.selection_id.clone(),
                odds: if quote.withdrawn { 0.0 } else { quote.odds },
                state,
                withdrawn: quote.withdrawn,
            });
        }
    }
    Ok(ClientMatchSnapshot {
        match_id: match_id.to_owned(),
        sequence: live.sequence,
        state,
        selections,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use odds_proto::v1::{MarketKey, MarketType};

    /// The documented schema of `GET /markets` must stay the real serialization.
    #[test]
    fn the_markets_schema_mirrors_the_protobuf_json() {
        let real = ClientMatchSnapshot {
            match_id: "m-1".into(),
            sequence: 7,
            state: MarketState::Suspended as i32,
            selections: vec![ClientSelection {
                market: Some(MarketKey {
                    match_id: "m-1".into(),
                    market_type: MarketType::PlayerToScore as i32,
                    line: 0.5,
                    player_id: "p-9".into(),
                }),
                selection_id: "YES".into(),
                odds: 3.25,
                state: MarketState::Suspended as i32,
                withdrawn: true,
            }],
        };
        let mirror = MatchSnapshotJson {
            match_id: "m-1".into(),
            sequence: "7".into(),
            state: "MARKET_STATE_SUSPENDED".into(),
            selections: vec![SelectionJson {
                market: MarketKeyJson {
                    match_id: "m-1".into(),
                    market_type: "MARKET_TYPE_PLAYER_TO_SCORE".into(),
                    line: 0.5,
                    player_id: "p-9".into(),
                },
                selection_id: "YES".into(),
                odds: 3.25,
                state: "MARKET_STATE_SUSPENDED".into(),
                withdrawn: true,
            }],
        };
        assert_eq!(
            serde_json::to_value(&real).unwrap(),
            serde_json::to_value(&mirror).unwrap()
        );
    }

    #[test]
    fn a_match_without_commands_is_shown_open() {
        assert_eq!(
            client_state(MarketState::Unspecified as i32),
            MarketState::Open as i32
        );
        assert_eq!(
            client_state(MarketState::Suspended as i32),
            MarketState::Suspended as i32
        );
    }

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
