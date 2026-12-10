//! Model parameters from `models.parameters`: rates for every ordered pair and player shares.

use std::collections::HashMap;

use odds_proto::v1::ModelParameters;
use pricing_core::MatchRates;

#[derive(Debug, Clone, Default)]
pub struct ModelStore {
    pub version: String,
    pub rho: f64,
    pairs: HashMap<(String, String), (f64, f64)>,
    shares: HashMap<String, (String, f64)>,
}

impl ModelStore {
    pub fn from_proto(message: &ModelParameters) -> Self {
        Self {
            version: message.version.clone(),
            rho: message.rho,
            pairs: message
                .pairs
                .iter()
                .map(|p| {
                    (
                        (p.home_team_id.clone(), p.away_team_id.clone()),
                        (p.home_rate, p.away_rate),
                    )
                })
                .collect(),
            shares: message
                .player_shares
                .iter()
                .map(|s| (s.player_id.clone(), (s.team_id.clone(), s.share)))
                .collect(),
        }
    }

    pub fn rates(&self, home: &str, away: &str) -> Option<MatchRates> {
        let (h, a) = *self.pairs.get(&(home.to_owned(), away.to_owned()))?;
        MatchRates::new(h, a, self.rho).ok()
    }

    pub fn share(&self, player_id: &str) -> f64 {
        self.shares.get(player_id).map_or(0.0, |(_, share)| *share)
    }

    pub fn pairs(&self) -> usize {
        self.pairs.len()
    }
}
