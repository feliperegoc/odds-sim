//! Turns events, market commands and model parameters into numbered `PriceUpdate`s.
//!
//! Pure: time comes in as arguments, so every rule here is tested without Kafka.
//! * a match's first publication (after kick-off) is a snapshot;
//! * later ones carry only what changed, with `sequence` growing by one per match;
//! * while a match is suspended (from `markets.control`) nothing is published; reopening
//!   publishes a fresh snapshot priced on the latest state (rule 5).

use std::collections::HashMap;

use odds_proto::v1::{
    MarketKey, MarketState, MarketStatus, MatchEvent, ModelParameters, PriceUpdate, SelectionPrice,
};
use pricing_core::{MarketType, PricingConfig};
use prost_types::Timestamp;

use crate::book::{Applied, BookError, MatchBook, Quote};
use crate::params::ModelStore;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counters {
    pub events: u64,
    pub updates: u64,
    pub quotes: u64,
    pub held_while_suspended: u64,
    pub without_rates: u64,
    pub pricing_errors: u64,
}

pub struct Engine {
    pricing: PricingConfig,
    min_odds_change: f64,
    match_minutes: f64,
    model_name: String,
    model: Option<ModelStore>,
    books: HashMap<String, MatchBook>,
    pub counters: Counters,
}

/// Result of handling one input.
#[derive(Debug, Default)]
pub struct Outcome {
    pub update: Option<PriceUpdate>,
    /// Nanoseconds spent in the pricing core, for the per-stage histogram.
    pub pricing_ns: u64,
}

fn timestamp(ns: i64) -> Timestamp {
    Timestamp {
        seconds: ns.div_euclid(1_000_000_000),
        nanos: ns.rem_euclid(1_000_000_000) as i32,
    }
}

fn proto_market_type(market: MarketType) -> i32 {
    use odds_proto::v1::MarketType as P;
    (match market {
        MarketType::MatchResult => P::MatchResult,
        MarketType::TotalGoals => P::TotalGoals,
        MarketType::AsianHandicap => P::AsianHandicap,
        MarketType::BothTeamsToScore => P::BothTeamsToScore,
        MarketType::PlayerToScore => P::PlayerToScore,
    }) as i32
}

impl Engine {
    pub fn new(
        pricing: PricingConfig,
        min_odds_change: f64,
        match_minutes: f64,
        model_name: &str,
    ) -> Self {
        Self {
            pricing,
            min_odds_change,
            match_minutes,
            model_name: model_name.to_owned(),
            model: None,
            books: HashMap::new(),
            counters: Counters::default(),
        }
    }

    pub fn model_version(&self) -> Option<&str> {
        self.model.as_ref().map(|m| m.version.as_str())
    }

    pub fn live_matches(&self) -> usize {
        self.books.len()
    }

    /// Latest parameters of our model; other models on the topic are ignored.
    pub fn handle_parameters(&mut self, message: &ModelParameters) -> bool {
        if message.model_name != self.model_name {
            return false;
        }
        self.model = Some(ModelStore::from_proto(message));
        true
    }

    pub fn handle_event(
        &mut self,
        event: &MatchEvent,
        created_ns: Option<i64>,
        now_ns: impl Fn() -> i64,
    ) -> Outcome {
        self.counters.events += 1;
        let book = self
            .books
            .entry(event.match_id.clone())
            .or_insert_with(|| MatchBook::new(&event.match_id, self.match_minutes));
        match book.apply(event) {
            Applied::Ignore => Outcome::default(),
            Applied::Finished => {
                self.books.remove(&event.match_id);
                Outcome::default()
            }
            Applied::Reprice => {
                let snapshot = book.sequence == 0;
                self.reprice(
                    &event.match_id,
                    snapshot,
                    &event.event_id,
                    created_ns,
                    now_ns,
                )
            }
        }
    }

    /// Suspends or reopens a whole match. Market-level commands arrive in phase 5.
    pub fn handle_status(&mut self, status: &MarketStatus, now_ns: impl Fn() -> i64) -> Outcome {
        let Some(book) = self.books.get_mut(&status.match_id) else {
            return Outcome::default();
        };
        let state = MarketState::try_from(status.state).unwrap_or(MarketState::Unspecified);
        match state {
            MarketState::Suspended => {
                book.suspended = true;
                Outcome::default()
            }
            MarketState::Open if book.suspended => {
                book.suspended = false;
                let event_id = status.triggering_event_id.clone();
                self.reprice(&status.match_id, true, &event_id, None, now_ns)
            }
            _ => Outcome::default(),
        }
    }

    fn reprice(
        &mut self,
        match_id: &str,
        snapshot: bool,
        source_event_id: &str,
        created_ns: Option<i64>,
        now_ns: impl Fn() -> i64,
    ) -> Outcome {
        let Some(model) = &self.model else {
            self.counters.without_rates += 1;
            return Outcome::default();
        };
        let Some(book) = self.books.get_mut(match_id) else {
            return Outcome::default();
        };
        let started = now_ns();
        let markets = match book.price(model, &self.pricing) {
            Ok(markets) => markets,
            Err(BookError::NoRates { .. }) => {
                self.counters.without_rates += 1;
                return Outcome::default();
            }
            Err(BookError::Pricing(_)) => {
                self.counters.pricing_errors += 1;
                return Outcome::default();
            }
        };
        let pricing_ns = u64::try_from(now_ns() - started).unwrap_or(0);
        if book.suspended {
            // Keep pricing so the reopening snapshot is current, but publish nothing (rule 5).
            self.counters.held_while_suspended += 1;
            return Outcome {
                update: None,
                pricing_ns,
            };
        }
        let quotes = book.delta(&markets, self.min_odds_change, snapshot);
        if quotes.is_empty() {
            return Outcome {
                update: None,
                pricing_ns,
            };
        }
        book.sequence += 1;
        self.counters.updates += 1;
        self.counters.quotes += quotes.len() as u64;
        let update = PriceUpdate {
            match_id: match_id.to_owned(),
            sequence: book.sequence,
            is_snapshot: snapshot,
            prices: quotes
                .iter()
                .map(|q| selection_price(match_id, q))
                .collect(),
            source_event_id: source_event_id.to_owned(),
            source_event_created_at: created_ns.map(timestamp),
            published_at: Some(timestamp(now_ns())),
        };
        Outcome {
            update: Some(update),
            pricing_ns,
        }
    }
}

fn selection_price(match_id: &str, quote: &Quote) -> SelectionPrice {
    SelectionPrice {
        market: Some(MarketKey {
            match_id: match_id.to_owned(),
            market_type: proto_market_type(quote.key.market_type),
            line: quote.line,
            player_id: quote.key.player_id.clone(),
        }),
        selection_id: quote.key.selection_id.to_owned(),
        probability: quote.probability,
        odds: quote.odds,
        state: MarketState::Open as i32,
        withdrawn: quote.withdrawn,
    }
}
