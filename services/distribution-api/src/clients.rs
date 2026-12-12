//! B2B clients (sportsbooks) and their commercial settings, read from Postgres (`clients`,
//! `client_catalog`, `client_credentials`) and cached for a short time, so a change made in
//! the database reaches the API within `client_cache_ttl_ms`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use pricing_core::MarginMethod;
use serde::Serialize;
use tokio::sync::{Mutex, RwLock};
use tokio_postgres::NoTls;

/// What `GET /clients/{client_id}/config` returns.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
pub struct ClientConfig {
    pub id: String,
    pub code: String,
    pub name: String,
    /// Bookmaker margin applied to this client's odds (rule 3).
    pub margin: f64,
    /// PROPORTIONAL, POWER or SHIN.
    pub margin_method: String,
    /// Largest relative odds move accepted when a bet is placed (rule 8).
    pub odds_tolerance: f64,
    pub live_bet_delay_ms: i32,
    pub max_stake_minor: i64,
    pub exposure_cap_minor: i64,
    pub currency: String,
    /// Market types the client receives (`MATCH_RESULT`, `TOTAL_GOALS`, ...).
    pub catalog: Vec<String>,
}

impl ClientConfig {
    pub fn method(&self) -> MarginMethod {
        match self.margin_method.as_str() {
            "POWER" => MarginMethod::Power,
            "SHIN" => MarginMethod::Shin,
            _ => MarginMethod::Proportional,
        }
    }

    /// Whether the client receives this market type (proto name, e.g. `MARKET_TYPE_TOTAL_GOALS`).
    pub fn offers(&self, market_type: &str) -> bool {
        let short = market_type.trim_start_matches("MARKET_TYPE_");
        self.catalog.iter().any(|m| m == short)
    }
}

/// A client with the hash of its secret (never serialized).
#[derive(Debug, Clone)]
pub struct ClientRecord {
    pub config: ClientConfig,
    pub secret_hash: Option<String>,
}

const QUERY: &str = "
    SELECT c.id::text, c.code, c.name, c.margin::float8, c.margin_method::text,
           c.odds_tolerance::float8, c.live_bet_delay_ms, c.max_stake_minor,
           c.exposure_cap_minor, c.currency::text,
           COALESCE(array_agg(cc.market_type::text ORDER BY cc.market_type)
                    FILTER (WHERE cc.market_type IS NOT NULL), '{}') AS catalog,
           cr.secret_hash
      FROM clients c
      LEFT JOIN client_catalog cc ON cc.client_id = c.id
      LEFT JOIN client_credentials cr ON cr.client_id = c.id
     WHERE c.id::text = $1
     GROUP BY c.id, cr.secret_hash";

/// A cached lookup: when it was made and what it found (`None`: no such client).
type CacheEntry = (Instant, Option<Arc<ClientRecord>>);

/// Clients by id, cached.
pub struct ClientStore {
    url: String,
    ttl: Duration,
    connection: Mutex<Option<tokio_postgres::Client>>,
    cache: RwLock<HashMap<String, CacheEntry>>,
}

impl ClientStore {
    pub fn new(url: &str, ttl: Duration) -> Self {
        Self {
            url: url.to_owned(),
            ttl,
            connection: Mutex::new(None),
            cache: RwLock::new(HashMap::new()),
        }
    }

    /// The client, from the cache when fresh; `None` when it does not exist.
    pub async fn get(&self, id: &str) -> anyhow::Result<Option<Arc<ClientRecord>>> {
        if let Some((at, record)) = self.cache.read().await.get(id)
            && at.elapsed() < self.ttl
        {
            return Ok(record.clone());
        }
        let record = self.load(id).await?.map(Arc::new);
        self.cache
            .write()
            .await
            .insert(id.to_owned(), (Instant::now(), record.clone()));
        Ok(record)
    }

    async fn load(&self, id: &str) -> anyhow::Result<Option<ClientRecord>> {
        let mut guard = self.connection.lock().await;
        if guard.as_ref().is_none_or(tokio_postgres::Client::is_closed) {
            let (client, connection) = tokio_postgres::connect(&self.url, NoTls)
                .await
                .context("connecting to postgres")?;
            tokio::spawn(async move {
                if let Err(error) = connection.await {
                    tracing::warn!(%error, "postgres connection closed");
                }
            });
            *guard = Some(client);
        }
        let client = guard.as_ref().expect("connected above");
        let row = client
            .query_opt(QUERY, &[&id])
            .await
            .context("loading client")?;
        Ok(row.map(|r| ClientRecord {
            config: ClientConfig {
                id: r.get(0),
                code: r.get(1),
                name: r.get(2),
                margin: r.get(3),
                margin_method: r.get(4),
                odds_tolerance: r.get(5),
                live_bet_delay_ms: r.get(6),
                max_stake_minor: r.get(7),
                exposure_cap_minor: r.get(8),
                currency: r.get(9),
                catalog: r.get(10),
            },
            secret_hash: r.get(11),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(catalog: &[&str], method: &str) -> ClientConfig {
        ClientConfig {
            id: "c".into(),
            code: "c".into(),
            name: "C".into(),
            margin: 0.05,
            margin_method: method.into(),
            odds_tolerance: 0.02,
            live_bet_delay_ms: 3000,
            max_stake_minor: 1,
            exposure_cap_minor: 1,
            currency: "BRL".into(),
            catalog: catalog.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn the_catalog_matches_proto_market_names() {
        let c = config(&["MATCH_RESULT", "TOTAL_GOALS"], "PROPORTIONAL");
        assert!(c.offers("MARKET_TYPE_MATCH_RESULT"));
        assert!(c.offers("TOTAL_GOALS"));
        assert!(!c.offers("MARKET_TYPE_ASIAN_HANDICAP"));
    }

    #[test]
    fn the_margin_method_comes_from_the_database_enum() {
        assert_eq!(config(&[], "SHIN").method(), MarginMethod::Shin);
        assert_eq!(config(&[], "POWER").method(), MarginMethod::Power);
        assert_eq!(
            config(&[], "PROPORTIONAL").method(),
            MarginMethod::Proportional
        );
    }
}
