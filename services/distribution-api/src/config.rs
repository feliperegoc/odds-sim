//! API configuration: defaults below, overridden by `API_*` environment variables.

use figment::{
    Figment,
    providers::{Env, Serialized},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiConfig {
    pub brokers: String,
    pub prices_topic: String,
    pub control_topic: String,
    pub events_topic: String,
    pub valkey_url: String,
    /// At start-up the topics are read from this long before now, so the messages Valkey did
    /// not hold yet are not missed; the second look at Valkey happens this long after loading.
    pub lookback_ms: u64,
    /// `match.events` is read from this long before now to rebuild the fixtures; fixtures
    /// without events for this long are dropped (same as the engine's idle match TTL).
    pub fixtures_lookback_ms: u64,
    pub http_addr: String,
    pub stats_log_secs: u64,
    /// librdkafka: send small messages at once instead of waiting to coalesce them (Nagle).
    pub socket_nagle_disable: bool,
    /// librdkafka: longest time the broker may hold a fetch when there is no data.
    pub fetch_wait_max_ms: u32,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            brokers: "localhost:19092".into(),
            prices_topic: "prices.updates".into(),
            control_topic: "markets.control".into(),
            events_topic: "match.events".into(),
            valkey_url: "redis://localhost:6379".into(),
            lookback_ms: 10_000,
            fixtures_lookback_ms: 10_800_000,
            http_addr: "0.0.0.0:9200".into(),
            stats_log_secs: 30,
            socket_nagle_disable: true,
            fetch_wait_max_ms: 10,
        }
    }
}

impl ApiConfig {
    pub fn load() -> Result<Self, Box<figment::Error>> {
        Figment::from(Serialized::defaults(Self::default()))
            .merge(Env::prefixed("API_"))
            .extract()
            .map_err(Box::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::result_large_err)] // figment::Jail's error type, test only
    fn environment_overrides_defaults() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("API_LOOKBACK_MS", "2500");
            jail.set_env("API_BROKERS", "redpanda:9092");
            let config = ApiConfig::load().map_err(|e| e.to_string())?;
            assert_eq!(config.lookback_ms, 2_500);
            assert_eq!(config.brokers, "redpanda:9092");
            assert_eq!(config.prices_topic, "prices.updates");
            Ok(())
        });
    }
}
