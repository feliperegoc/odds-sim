//! Engine configuration: defaults below, overridden by `ENGINE_*` environment variables.

use figment::{
    Figment,
    providers::{Env, Serialized},
};
use pricing_core::MarginMethod;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineConfig {
    pub brokers: String,
    pub events_topic: String,
    pub prices_topic: String,
    pub control_topic: String,
    pub params_topic: String,
    /// Compacted topic with one checkpoint per partition of the events topic.
    pub checkpoint_topic: String,
    pub checkpoint_interval_ms: u64,
    /// Matches without any input for this long are dropped (a feed that died mid-match).
    pub idle_match_ttl_s: u64,
    pub model_name: String,
    /// Bookmaker margin (rule 3) and its method.
    pub margin: f64,
    pub margin_method: MarginMethod,
    pub min_odds: f64,
    pub min_probability: f64,
    /// A published selection is re-sent only when its odds move by at least this much.
    pub min_odds_change: f64,
    pub match_minutes: f64,
    pub valkey_url: String,
    pub clickhouse_url: String,
    pub clickhouse_user: String,
    pub clickhouse_password: String,
    pub history_batch_rows: usize,
    pub history_flush_ms: u64,
    /// Bounded queue between the critical path and the sinks; when full, rows are dropped
    /// (and counted) rather than slowing pricing down.
    pub sink_queue: usize,
    pub otlp_endpoint: String,
    pub telemetry_export_ms: u64,
    /// One published update in N gets a trace with one span per stage.
    pub trace_every: u64,
    pub http_addr: String,
    pub stats_log_secs: u64,
    /// librdkafka: send small messages at once instead of waiting to coalesce them (Nagle).
    pub socket_nagle_disable: bool,
    /// librdkafka: longest time the broker may hold a fetch when there is no data.
    pub fetch_wait_max_ms: u32,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            brokers: "localhost:19092".into(),
            events_topic: "match.events".into(),
            prices_topic: "prices.updates".into(),
            control_topic: "markets.control".into(),
            params_topic: "models.parameters".into(),
            checkpoint_topic: "engine.checkpoints".into(),
            checkpoint_interval_ms: 1_000,
            idle_match_ttl_s: 10_800,
            model_name: "odds-score-model".into(),
            margin: 0.06,
            margin_method: MarginMethod::Proportional,
            min_odds: 1.01,
            min_probability: 0.004,
            min_odds_change: 0.001,
            match_minutes: 90.0,
            valkey_url: "redis://localhost:6379".into(),
            clickhouse_url: "http://localhost:8123".into(),
            clickhouse_user: "odds".into(),
            clickhouse_password: "local-dev-only".into(),
            history_batch_rows: 5_000,
            history_flush_ms: 1_000,
            sink_queue: 200_000,
            otlp_endpoint: "http://localhost:4318".into(),
            telemetry_export_ms: 5_000,
            trace_every: 50,
            http_addr: "0.0.0.0:9100".into(),
            stats_log_secs: 10,
            socket_nagle_disable: true,
            fetch_wait_max_ms: 10,
        }
    }
}

impl EngineConfig {
    pub fn load() -> Result<Self, Box<figment::Error>> {
        Figment::from(Serialized::defaults(Self::default()))
            .merge(Env::prefixed("ENGINE_"))
            .extract()
            .map_err(Box::new)
    }

    pub fn pricing(&self) -> pricing_core::PricingConfig {
        pricing_core::PricingConfig {
            margin: self.margin,
            method: self.margin_method,
            min_odds: self.min_odds,
            min_probability: self.min_probability,
            ..pricing_core::PricingConfig::default()
        }
    }
}
