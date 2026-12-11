//! State of one match and the prices last published for it.
//!
//! `apply` folds a match event into the state; `price` runs the pricing core on the current
//! state; `delta` keeps only what changed since the last publication (rule: "publish only
//! what changed"), including selections that stopped being offered.

use std::collections::{HashMap, HashSet};

use odds_proto::v1::{MatchEvent, MatchEventType, Team};
use pricing_core::{
    MarketPrice, MarketType, MatchRates, MatchState, PlayerShare, PricingConfig, PricingError,
};

use crate::params::ModelStore;

/// Identity of one selection across updates.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SelectionKey {
    pub market_type: MarketType,
    /// Line in thousandths of a goal, so the key can be hashed.
    pub line_milli: i32,
    pub player_id: String,
    pub selection_id: &'static str,
}

/// One selection to publish.
#[derive(Debug, Clone, PartialEq)]
pub struct Quote {
    pub key: SelectionKey,
    pub line: f64,
    pub probability: f64,
    pub odds: f64,
    pub withdrawn: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// The state changed in a way that moves prices: reprice and publish the delta.
    Reprice,
    /// Nothing to price (e.g. lineups before kick-off).
    Ignore,
    /// The match is over: stop pricing it.
    Finished,
}

#[derive(Debug, Clone)]
pub struct MatchBook {
    pub match_id: String,
    pub home_team: String,
    pub away_team: String,
    pub duration: f64,
    pub minute: f64,
    pub home_goals: u32,
    pub away_goals: u32,
    pub home_reds: u32,
    pub away_reds: u32,
    pub started: bool,
    pub finished: bool,
    pub suspended: bool,
    pub sequence: u64,
    home_lineup: Vec<String>,
    away_lineup: Vec<String>,
    on_pitch: HashSet<String>,
    home_scorers: Vec<String>,
    away_scorers: Vec<String>,
    props: Option<[(String, bool); 2]>,
    last: HashMap<SelectionKey, f64>,
}

impl MatchBook {
    pub fn new(match_id: &str, duration: f64) -> Self {
        Self {
            match_id: match_id.to_owned(),
            home_team: String::new(),
            away_team: String::new(),
            duration,
            minute: 0.0,
            home_goals: 0,
            away_goals: 0,
            home_reds: 0,
            away_reds: 0,
            started: false,
            finished: false,
            suspended: false,
            sequence: 0,
            home_lineup: Vec::new(),
            away_lineup: Vec::new(),
            on_pitch: HashSet::new(),
            home_scorers: Vec::new(),
            away_scorers: Vec::new(),
            props: None,
            last: HashMap::new(),
        }
    }

    /// Folds one event into the state.
    pub fn apply(&mut self, event: &MatchEvent) -> Applied {
        if !event.home_team_id.is_empty() {
            self.home_team.clone_from(&event.home_team_id);
            self.away_team.clone_from(&event.away_team_id);
        }
        self.minute = (f64::from(event.match_clock_seconds) / 60.0).min(self.duration);
        self.home_goals = event.home_score;
        self.away_goals = event.away_score;
        let home = event.team == Team::Home as i32;
        match MatchEventType::try_from(event.r#type).unwrap_or(MatchEventType::Unspecified) {
            MatchEventType::LineupAnnounced => {
                let lineup = event.lineup_player_ids.clone();
                self.on_pitch.extend(lineup.iter().cloned());
                if home {
                    self.home_lineup = lineup;
                } else {
                    self.away_lineup = lineup;
                }
                Applied::Ignore
            }
            MatchEventType::KickOff => {
                self.started = true;
                Applied::Reprice
            }
            MatchEventType::Goal => {
                if home {
                    self.home_scorers.push(event.player_id.clone());
                } else {
                    self.away_scorers.push(event.player_id.clone());
                }
                Applied::Reprice
            }
            MatchEventType::VarReviewEnded => {
                if event.var_overturned {
                    if home {
                        self.home_scorers.pop();
                    } else {
                        self.away_scorers.pop();
                    }
                }
                Applied::Reprice
            }
            MatchEventType::RedCard => {
                if home {
                    self.home_reds += 1;
                } else {
                    self.away_reds += 1;
                }
                self.on_pitch.remove(&event.player_id);
                Applied::Reprice
            }
            MatchEventType::Substitution => {
                self.on_pitch.remove(&event.replaced_player_id);
                self.on_pitch.insert(event.player_id.clone());
                Applied::Reprice
            }
            MatchEventType::FullTime | MatchEventType::Abandoned => {
                self.finished = true;
                Applied::Finished
            }
            _ if self.started => Applied::Reprice,
            _ => Applied::Ignore,
        }
    }

    fn state(&self) -> MatchState {
        MatchState {
            minute: self.minute,
            duration: self.duration,
            home_goals: self.home_goals,
            away_goals: self.away_goals,
            home_reds: self.home_reds,
            away_reds: self.away_reds,
        }
    }

    /// The best-scoring starter of each side gets the player-to-score prop.
    fn choose_props(&mut self, model: &ModelStore) {
        if self.props.is_some() || self.home_lineup.is_empty() || self.away_lineup.is_empty() {
            return;
        }
        let best = |lineup: &[String]| {
            lineup
                .iter()
                .max_by(|a, b| {
                    model
                        .share(a)
                        .total_cmp(&model.share(b))
                        .then_with(|| b.cmp(a))
                })
                .cloned()
                .unwrap_or_default()
        };
        self.props = Some([
            (best(&self.home_lineup), true),
            (best(&self.away_lineup), false),
        ]);
    }

    fn players(&self, model: &ModelStore) -> Vec<PlayerShare> {
        let Some(props) = &self.props else {
            return Vec::new();
        };
        props
            .iter()
            .filter(|(id, _)| !id.is_empty())
            .map(|(id, home)| {
                let scorers = if *home {
                    &self.home_scorers
                } else {
                    &self.away_scorers
                };
                PlayerShare {
                    player_id: id.clone(),
                    home: *home,
                    share: if self.on_pitch.contains(id) {
                        model.share(id).clamp(0.0, 1.0)
                    } else {
                        0.0
                    },
                    has_scored: scorers.contains(id),
                }
            })
            .collect()
    }

    pub fn rates(&self, model: &ModelStore) -> Option<MatchRates> {
        model.rates(&self.home_team, &self.away_team)
    }

    /// Every market for the current state.
    pub fn price(
        &mut self,
        model: &ModelStore,
        config: &PricingConfig,
    ) -> Result<Vec<MarketPrice>, BookError> {
        let rates = self.rates(model).ok_or_else(|| BookError::NoRates {
            home: self.home_team.clone(),
            away: self.away_team.clone(),
        })?;
        self.choose_props(model);
        let players = self.players(model);
        Ok(pricing_core::price_match(
            &rates,
            &self.state(),
            config,
            &players,
        )?)
    }

    /// What to publish: every published selection for a snapshot, otherwise only selections
    /// whose odds moved by `min_change` or that appeared or were withdrawn.
    pub fn delta(
        &mut self,
        markets: &[MarketPrice],
        min_change: f64,
        snapshot: bool,
    ) -> Vec<Quote> {
        let mut quotes = Vec::new();
        let mut seen = HashSet::with_capacity(self.last.len());
        for market in markets {
            let line_milli = (market.line * 1000.0).round() as i32;
            for selection in &market.selections {
                let key = SelectionKey {
                    market_type: market.market_type,
                    line_milli,
                    player_id: market.player_id.clone(),
                    selection_id: selection.selection_id,
                };
                let previous = self.last.get(&key).copied();
                if selection.published {
                    seen.insert(key.clone());
                    let moved =
                        previous.is_none_or(|odds| (odds - selection.odds).abs() >= min_change);
                    if snapshot || moved {
                        self.last.insert(key.clone(), selection.odds);
                        quotes.push(Quote {
                            key,
                            line: market.line,
                            probability: selection.fair_probability,
                            odds: selection.odds,
                            withdrawn: false,
                        });
                    }
                } else if previous.is_some() {
                    self.last.remove(&key);
                    quotes.push(Quote {
                        key,
                        line: market.line,
                        probability: selection.fair_probability,
                        odds: 0.0,
                        withdrawn: true,
                    });
                }
            }
        }
        if snapshot {
            self.last.retain(|key, _| seen.contains(key));
        }
        quotes
    }

    pub fn published_selections(&self) -> usize {
        self.last.len()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BookError {
    #[error("no model rates for {home} vs {away}")]
    NoRates { home: String, away: String },
    #[error(transparent)]
    Pricing(#[from] PricingError),
}
