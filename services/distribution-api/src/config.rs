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
    /// Clients, catalogs and credentials (libpq URL).
    pub postgres_url: String,
    /// Ed25519 PKCS#8 PEM signing the access tokens; empty = an ephemeral key per start.
    pub jwt_private_key: String,
    pub token_ttl_s: i64,
    /// A change to a client in Postgres reaches the API within this time.
    pub client_cache_ttl_ms: u64,
    /// Lowest odds sent to any client (rule 3).
    pub min_odds: f64,
    /// Book events buffered for the profile workers, which take them within microseconds. A
    /// broadcast ring keeps its last values alive until overwritten (a delta holds whole
    /// markets, ~6 KB), so this is memory held for good: enough for bursts only. A worker
    /// that falls behind it leaves a hole its clients repair with a snapshot.
    pub event_buffer: usize,
    /// Frames buffered per profile (held for good, like `event_buffer`); a connection that
    /// falls this far behind is closed as a slow consumer (~30 s of frames at 30 per second).
    pub ws_queue: usize,
    /// Initial read buffer of each socket (grows for a larger client message).
    pub ws_read_buffer_bytes: usize,
    /// Bytes a socket may have waiting to be written before its send fails.
    pub ws_max_write_buffer_bytes: usize,
    /// Largest message a client may send (a subscription to ~1,500 matches fits).
    pub ws_max_client_message_bytes: usize,
    /// Heartbeat period on every WebSocket.
    pub heartbeat_ms: u64,
    /// At start-up the topics are read from this long before now, so the messages Valkey did
    /// not hold yet are not missed; the second look at Valkey happens this long after loading.
    pub lookback_ms: u64,
    /// `match.events` is read from this long before now to rebuild the fixtures; fixtures
    /// without events and books without messages for this long are dropped (same as the
    /// engine's idle match TTL).
    pub fixtures_lookback_ms: u64,
    pub http_addr: String,
    /// Runtime threads (connections, profile workers, HTTP); 0 = one per available core.
    pub worker_threads: usize,
    pub stats_log_secs: u64,
    /// OTLP/HTTP collector for the latency histogram; empty = in-process only.
    pub otlp_endpoint: String,
    pub telemetry_export_ms: u64,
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
            postgres_url: "postgres://odds@localhost:5432/odds".into(),
            jwt_private_key: String::new(),
            token_ttl_s: 900,
            client_cache_ttl_ms: 30_000,
            min_odds: 1.01,
            event_buffer: 1_024,
            ws_read_buffer_bytes: 4_096,
            ws_max_write_buffer_bytes: 1 << 20,
            ws_max_client_message_bytes: 64 << 10,
            ws_queue: 1_024,
            heartbeat_ms: 5_000,
            lookback_ms: 10_000,
            fixtures_lookback_ms: 10_800_000,
            http_addr: "0.0.0.0:9200".into(),
            worker_threads: 0,
            stats_log_secs: 30,
            otlp_endpoint: String::new(),
            telemetry_export_ms: 5_000,
            socket_nagle_disable: true,
            fetch_wait_max_ms: 10,
        }
    }
}

impl ApiConfig {
    /// Configuration safe to log (no key material).
    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        if !copy.jwt_private_key.is_empty() {
            copy.jwt_private_key = "<set>".into();
        }
        if let Some(at) = copy.postgres_url.find('@')
            && let Some(colon) = copy.postgres_url[..at].rfind(':')
            && colon > "postgres://".len()
        {
            copy.postgres_url.replace_range(colon + 1..at, "***");
        }
        copy
    }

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

    #[test]
    fn secrets_never_reach_the_logs() {
        let config = ApiConfig {
            jwt_private_key: "configured-signing-key-value".into(),
            postgres_url: "postgres://odds:hunter2@postgres:5432/odds".into(),
            ..ApiConfig::default()
        };
        let shown = format!("{:?}", config.redacted());
        assert!(
            !shown.contains("hunter2") && !shown.contains("configured-signing-key-value"),
            "{shown}"
        );
        assert!(shown.contains("jwt_private_key: \"<set>\""), "{shown}");
        assert!(shown.contains("postgres://odds:***@postgres:5432/odds"));
    }
}
