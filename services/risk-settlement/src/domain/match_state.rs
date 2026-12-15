//! What risk knows about one match: phase, score, who played and who scored.

use std::collections::{BTreeMap, HashMap, HashSet};

use odds_proto::v1::{MarketType, MatchEvent, MatchEventType, PriceUpdate, Team};

/// Where the match is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Phase {
    #[default]
    PreMatch,
    Live,
    Finished,
    Abandoned,
}

/// One price of a selection, as read: only what risk needs (the proto message per price
/// took most of the memory with a few hundred matches).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PricePoint {
    pub at_ns: i64,
    pub probability: f64,
    pub odds: f64,
    pub withdrawn: bool,
}

/// A market of one match, hashable (line in thousandths of a goal).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MarketRef {
    pub market_type: MarketType,
    pub line_milli: i32,
    pub player_id: String,
}

impl MarketRef {
    pub fn new(market_type: MarketType, line: f64, player_id: &str) -> Self {
        Self {
            market_type,
            #[allow(clippy::cast_possible_truncation)]
            line_milli: (line * 1000.0).round() as i32,
            player_id: player_id.to_owned(),
        }
    }

    pub fn line(&self) -> f64 {
        f64::from(self.line_milli) / 1000.0
    }
}

#[derive(Debug, Clone, Default)]
pub struct MatchState {
    pub match_id: String,
    pub phase: Phase,
    pub home_goals: u32,
    pub away_goals: u32,
    /// Starters plus everyone who came on.
    pub played: HashSet<String>,
    pub scorers: HashMap<String, u32>,
    pub last_seen_ns: i64,
    /// Every price read, per selection, with the time it was read, oldest first.
    prices: HashMap<MarketRef, BTreeMap<String, Vec<PricePoint>>>,
    /// Scorers in order per side, so a goal overturned by VAR can be taken back.
    home_goal_scorers: Vec<String>,
    away_goal_scorers: Vec<String>,
}

impl MatchState {
    pub fn new(match_id: &str) -> Self {
        Self {
            match_id: match_id.to_owned(),
            ..Self::default()
        }
    }

    /// Folds one feed event into the state. The score comes from the event itself.
    pub fn apply_event(&mut self, event: &MatchEvent) {
        self.home_goals = event.home_score;
        self.away_goals = event.away_score;
        let home = event.team == Team::Home as i32;
        match MatchEventType::try_from(event.r#type).unwrap_or(MatchEventType::Unspecified) {
            MatchEventType::LineupAnnounced => {
                self.played.extend(event.lineup_player_ids.iter().cloned());
            }
            MatchEventType::KickOff if self.phase == Phase::PreMatch => self.phase = Phase::Live,
            MatchEventType::Substitution => {
                self.played.insert(event.player_id.clone());
            }
            MatchEventType::Goal => {
                let side = if home {
                    &mut self.home_goal_scorers
                } else {
                    &mut self.away_goal_scorers
                };
                side.push(event.player_id.clone());
                *self.scorers.entry(event.player_id.clone()).or_default() += 1;
            }
            MatchEventType::VarReviewEnded if event.var_overturned => {
                let side = if home {
                    &mut self.home_goal_scorers
                } else {
                    &mut self.away_goal_scorers
                };
                if let Some(player) = side.pop()
                    && let Some(goals) = self.scorers.get_mut(&player)
                {
                    *goals = goals.saturating_sub(1);
                }
            }
            MatchEventType::FullTime if self.phase != Phase::Abandoned => {
                self.phase = Phase::Finished;
            }
            MatchEventType::Abandoned if self.phase != Phase::Finished => {
                self.phase = Phase::Abandoned;
            }
            _ => {}
        }
    }

    /// Feed silent for too long: treated as abandoned (user decision, ADR 0012).
    pub fn abandon(&mut self) {
        if matches!(self.phase, Phase::PreMatch | Phase::Live) {
            self.phase = Phase::Abandoned;
        }
    }

    /// Records the prices of an update read at `at_ns`.
    pub fn apply_price(&mut self, update: &PriceUpdate, at_ns: i64) {
        for price in &update.prices {
            let Some(key) = price.market.as_ref() else {
                continue;
            };
            let market = MarketRef::new(
                MarketType::try_from(key.market_type).unwrap_or(MarketType::Unspecified),
                key.line,
                &key.player_id,
            );
            self.prices
                .entry(market)
                .or_default()
                .entry(price.selection_id.clone())
                .or_default()
                .push(PricePoint {
                    at_ns,
                    probability: price.probability,
                    odds: price.odds,
                    withdrawn: price.withdrawn,
                });
        }
    }

    pub fn latest(&self, market: &MarketRef, selection: &str) -> Option<&PricePoint> {
        self.history(market, selection)?.last()
    }

    /// Latest price of every selection of the market, ordered by selection id.
    pub fn market(&self, market: &MarketRef) -> Vec<(&str, &PricePoint)> {
        self.prices.get(market).map_or_else(Vec::new, |selections| {
            selections
                .iter()
                .filter_map(|(id, history)| history.last().map(|p| (id.as_str(), p)))
                .collect()
        })
    }

    /// Price in force at `at_ns`.
    pub fn price_at(&self, market: &MarketRef, selection: &str, at_ns: i64) -> Option<&PricePoint> {
        let history = self.history(market, selection)?;
        let index = history.partition_point(|p| p.at_ns <= at_ns);
        index.checked_sub(1).map(|i| &history[i])
    }

    /// First price read strictly after `at_ns`.
    pub fn first_price_after(
        &self,
        market: &MarketRef,
        selection: &str,
        at_ns: i64,
    ) -> Option<&PricePoint> {
        let history = self.history(market, selection)?;
        let index = history.partition_point(|p| p.at_ns <= at_ns);
        history.get(index)
    }

    fn history(&self, market: &MarketRef, selection: &str) -> Option<&Vec<PricePoint>> {
        self.prices.get(market)?.get(selection)
    }

    pub fn goals_of(&self, player_id: &str) -> u32 {
        self.scorers.get(player_id).copied().unwrap_or(0)
    }
}
