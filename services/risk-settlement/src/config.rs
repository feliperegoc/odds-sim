//! Service configuration: defaults below, overridden by `RISK_*` environment variables.

use figment::Figment;
use figment::providers::{Env, Serialized};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RiskConfig {
    pub brokers: String,
    pub postgres_url: String,
    pub http_addr: String,
    pub events_topic: String,
    pub prices_topic: String,
    pub control_topic: String,
    pub bets_topic: String,
    pub decisions_topic: String,
    pub settlements_topic: String,
    pub group_id: String,
    /// How far back the state topics are re-read on start (ADR 0012 item 2).
    pub replay_s: u64,
    /// A match with no feed message for this long is treated as abandoned.
    pub idle_match_ttl_s: u64,
    /// Ended matches stay in memory this long, then are forgotten.
    pub retain_finished_s: u64,
    pub stats_log_secs: u64,
}

impl Default for RiskConfig {
    fn default() -> Self {
        Self {
            brokers: "localhost:19092".into(),
            postgres_url: "postgres://odds@localhost:5432/odds".into(),
            http_addr: "0.0.0.0:9300".into(),
            events_topic: "match.events".into(),
            prices_topic: "prices.updates".into(),
            control_topic: "markets.control".into(),
            bets_topic: "bets.placed".into(),
            decisions_topic: "bets.decisions".into(),
            settlements_topic: "bets.settlements".into(),
            group_id: "risk-settlement".into(),
            replay_s: 10_800,
            idle_match_ttl_s: 10_800,
            retain_finished_s: 600,
            stats_log_secs: 10,
        }
    }
}

impl RiskConfig {
    pub fn load() -> Result<Self, Box<figment::Error>> {
        Figment::from(Serialized::defaults(Self::default()))
            .merge(Env::prefixed("RISK_"))
            .extract()
            .map_err(Box::new)
    }

    /// The configuration for logs, without the Postgres password.
    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        if let Some(at) = copy.postgres_url.find('@')
            && let Some(colon) = copy.postgres_url[..at].rfind(':')
            && colon > "postgres://".len()
        {
            copy.postgres_url.replace_range(colon + 1..at, "***");
        }
        copy
    }
}
