//! Turns events, market commands and model parameters into numbered `PriceUpdate`s and
//! `MarketStatus` commands.
//!
//! Pure: time and the status sink come in as arguments, so every rule is tested without Kafka.
//! * a dangerous event (goal, penalty, red card, VAR) suspends the match *before* pricing: the
//!   suspension is handed to `emit_status` immediately, so its latency excludes pricing;
//! * every transition is also the next update of the price stream (no prices, `state_change`),
//!   so prices and states of a match reach consumers in one order (ADR 0011, item 3b);
//! * a suspended match publishes no prices (rule 5); it reopens only after new prices are
//!   computed and no hold is left (rule 6), with a snapshot followed by the OPEN command;
//! * a match's first publication, every reopening and the first one after a restore are
//!   snapshots; otherwise only what changed, with `sequence` growing by one per match.

use std::collections::HashMap;

use live_control::{Reason, Signal, Transition};
use odds_proto::Timestamp;
use odds_proto::v1::{
    EngineCheckpoint, MarketKey, MarketState, MarketStatus, MarketStatusReason, MatchEvent,
    ModelParameters, PriceUpdate, SelectionPrice,
};
use pricing_core::{MarketType, PricingConfig};

use crate::book::{Applied, BookError, MatchBook, Quote, market_state, signal_of};
use crate::params::ModelStore;

/// `MarketStatus.origin` of the commands this engine publishes.
pub const ENGINE_ORIGIN: &str = "pricing-engine";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counters {
    pub events: u64,
    pub updates: u64,
    pub quotes: u64,
    pub statuses: u64,
    pub suspensions: u64,
    pub held_while_suspended: u64,
    pub without_rates: u64,
    pub pricing_errors: u64,
    pub restored_matches: u64,
}

pub struct Engine {
    pricing: PricingConfig,
    min_odds_change: f64,
    match_minutes: f64,
    model_name: String,
    model: Option<ModelStore>,
    books: HashMap<String, MatchBook>,
    /// Partitions of `match.events` whose saved state is out of date, by partition number.
    dirty: Vec<bool>,
    pub counters: Counters,
}

/// Result of handling one input, after any suspension was already emitted.
#[derive(Debug, Default)]
pub struct Outcome {
    pub update: Option<PriceUpdate>,
    /// Commands to publish after the update (the reopening).
    pub statuses_after: Vec<MarketStatus>,
    /// The same transitions as price-stream updates, aligned with `statuses_after`.
    pub state_updates_after: Vec<PriceUpdate>,
    /// Nanoseconds spent in the pricing core, for the per-stage histogram.
    pub pricing_ns: u64,
    /// The input suspended the match (always traced).
    pub suspended: bool,
}

pub fn timestamp(ns: i64) -> Timestamp {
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

fn proto_reason(reason: Reason) -> i32 {
    use MarketStatusReason as R;
    (match reason {
        Reason::Goal => R::Goal,
        Reason::Penalty => R::Penalty,
        Reason::RedCard => R::RedCard,
        Reason::VarReview => R::VarReview,
        Reason::Repriced => R::Repriced,
        Reason::Manual => R::Manual,
        Reason::FullTime => R::FullTime,
        Reason::Abandoned => R::Abandoned,
        Reason::Settled => R::Settled,
    }) as i32
}

/// A transition as published: the command for `markets.control` and the same command as the
/// next update of the price stream, so prices and states stay in one order (ADR 0011, 3b).
fn publication(
    book: &mut MatchBook,
    transition: Transition,
    event_id: &str,
    created_ns: Option<i64>,
    now: i64,
) -> (MarketStatus, PriceUpdate) {
    book.status_sequence += 1;
    let status = MarketStatus {
        match_id: book.match_id.clone(),
        markets: Vec::new(),
        state: market_state(transition.to) as i32,
        reason: proto_reason(transition.reason),
        triggering_event_id: event_id.to_owned(),
        sequence: book.status_sequence,
        changed_at: Some(timestamp(now)),
        origin: ENGINE_ORIGIN.to_owned(),
    };
    book.sequence += 1;
    let update = PriceUpdate {
        match_id: book.match_id.clone(),
        sequence: book.sequence,
        is_snapshot: false,
        prices: Vec::new(),
        source_event_id: event_id.to_owned(),
        source_event_created_at: created_ns.map(timestamp),
        published_at: Some(timestamp(now)),
        state_change: Some(status.clone()),
    };
    (status, update)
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
            dirty: Vec::new(),
            counters: Counters::default(),
        }
    }

    pub fn model_version(&self) -> Option<&str> {
        self.model.as_ref().map(|m| m.version.as_str())
    }

    pub fn live_matches(&self) -> usize {
        self.books.len()
    }

    pub fn book(&self, match_id: &str) -> Option<&MatchBook> {
        self.books.get(match_id)
    }

    /// Latest parameters of our model; other models on the topic are ignored.
    pub fn handle_parameters(&mut self, message: &ModelParameters) -> bool {
        if message.model_name != self.model_name {
            return false;
        }
        self.model = Some(ModelStore::from_proto(message));
        true
    }

    /// One match event. Suspensions go to `emit_status` before any pricing happens.
    pub fn handle_event(
        &mut self,
        event: &MatchEvent,
        created_ns: Option<i64>,
        partition: i32,
        now_ns: impl Fn() -> i64,
        mut emit_status: impl FnMut(MarketStatus, PriceUpdate),
    ) -> Outcome {
        self.counters.events += 1;
        let duration = self.match_minutes;
        let book = self
            .books
            .entry(event.match_id.clone())
            .or_insert_with(|| MatchBook::new(&event.match_id, duration));
        book.partition = partition;
        book.last_seen_ns = now_ns();
        let applied = book.apply(event);
        mark_dirty(&mut self.dirty, partition);
        let mut suspended = false;
        let mut reprice = matches!(applied, Applied::Reprice);
        if let Some(signal) = signal_of(event) {
            let decision = book.control.on_signal(signal);
            for transition in decision.transitions {
                suspended |= transition.to == live_control::State::Suspended;
                let (status, update) =
                    publication(book, transition, &event.event_id, created_ns, now_ns());
                emit_status(status, update);
                self.counters.statuses += 1;
            }
            reprice = decision.reprice && book.priceable();
        }
        if suspended {
            self.counters.suspensions += 1;
        }
        if matches!(applied, Applied::Finished) {
            self.books.remove(&event.match_id);
            return Outcome {
                suspended,
                ..Outcome::default()
            };
        }
        if !reprice {
            return Outcome {
                suspended,
                ..Outcome::default()
            };
        }
        let mut outcome = self.reprice(&event.match_id, &event.event_id, created_ns, &now_ns);
        outcome.suspended = suspended;
        outcome
    }

    /// A command from another service (e.g. a trader). Our own commands are ignored.
    pub fn handle_status(
        &mut self,
        status: &MarketStatus,
        now_ns: impl Fn() -> i64,
        mut emit_status: impl FnMut(MarketStatus, PriceUpdate),
    ) -> Outcome {
        if status.origin == ENGINE_ORIGIN {
            return Outcome::default();
        }
        let Some(book) = self.books.get_mut(&status.match_id) else {
            return Outcome::default();
        };
        book.last_seen_ns = now_ns();
        mark_dirty(&mut self.dirty, book.partition);
        let signal = match MarketState::try_from(status.state).unwrap_or(MarketState::Unspecified) {
            MarketState::Suspended => Signal::ManualSuspend,
            MarketState::Open => Signal::ManualReopen,
            MarketState::Voided => Signal::Abandoned,
            _ => return Outcome::default(),
        };
        let decision = book.control.on_signal(signal);
        let mut suspended = false;
        for transition in decision.transitions {
            suspended |= transition.to == live_control::State::Suspended;
            let (command, update) = publication(
                book,
                transition,
                &status.triggering_event_id,
                None,
                now_ns(),
            );
            emit_status(command, update);
            self.counters.statuses += 1;
        }
        if !decision.reprice || !book.priceable() {
            return Outcome {
                suspended,
                ..Outcome::default()
            };
        }
        let event_id = status.triggering_event_id.clone();
        let mut outcome = self.reprice(&status.match_id, &event_id, None, &now_ns);
        outcome.suspended = suspended;
        outcome
    }

    fn reprice(
        &mut self,
        match_id: &str,
        source_event_id: &str,
        created_ns: Option<i64>,
        now_ns: &impl Fn() -> i64,
    ) -> Outcome {
        let Some(book) = self.books.get_mut(match_id) else {
            return Outcome::default();
        };
        if !book.control.is_open() && book.control.state() != live_control::State::Suspended {
            return Outcome::default(); // closed, settled or voided: nothing to price
        }
        let held = !book.control.is_open();
        let Some(model) = &self.model else {
            self.counters.without_rates += 1;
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
        // The reopening is decided now (prices exist) but stamped and returned only after the
        // snapshot is built, so its time follows the repriced snapshot's (rule 6).
        let mut reopening = None;
        if held {
            match book.control.after_reprice() {
                Some(reopen) => {
                    book.needs_snapshot = true;
                    reopening = Some(reopen);
                }
                None => {
                    // Still held (penalty, VAR, trader): publish nothing (rule 5).
                    self.counters.held_while_suspended += 1;
                    return Outcome {
                        pricing_ns,
                        ..Outcome::default()
                    };
                }
            }
        }
        let snapshot = book.needs_snapshot;
        let quotes = book.delta(&markets, self.min_odds_change, snapshot);
        if quotes.is_empty() {
            let (statuses_after, state_updates_after) = reopening
                .map(|t| {
                    self.counters.statuses += 1;
                    publication(book, t, source_event_id, created_ns, now_ns())
                })
                .into_iter()
                .unzip();
            return Outcome {
                statuses_after,
                state_updates_after,
                pricing_ns,
                ..Outcome::default()
            };
        }
        book.needs_snapshot = false;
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
            state_change: None,
        };
        let (statuses_after, state_updates_after) = reopening
            .map(|t| {
                self.counters.statuses += 1;
                publication(book, t, source_event_id, created_ns, now_ns())
            })
            .into_iter()
            .unzip();
        Outcome {
            update: Some(update),
            statuses_after,
            state_updates_after,
            pricing_ns,
            suspended: false,
        }
    }

    /// Checkpoint of the live matches carried by one partition of `match.events`.
    pub fn checkpoint(&self, partition: i32, next_offset: i64, now_ns: i64) -> EngineCheckpoint {
        let mut matches: Vec<_> = self
            .books
            .values()
            .filter(|b| b.partition == partition)
            .map(MatchBook::snapshot)
            .collect();
        matches.sort_by(|a, b| a.match_id.cmp(&b.match_id));
        EngineCheckpoint {
            partition,
            next_offset,
            matches,
            taken_at: Some(timestamp(now_ns)),
        }
    }

    /// Whether the partition changed since the last call (and so needs a new checkpoint).
    pub fn take_dirty(&mut self, partition: i32) -> bool {
        usize::try_from(partition)
            .ok()
            .and_then(|i| self.dirty.get_mut(i))
            .is_some_and(std::mem::take)
    }

    /// Drops matches without any input for longer than `ttl_ns` (never finished, e.g. a feed
    /// that died). Returns how many were dropped; their partitions get a new checkpoint.
    pub fn evict_idle(&mut self, now_ns: i64, ttl_ns: i64) -> usize {
        let before = self.books.len();
        let dirty = &mut self.dirty;
        self.books.retain(|_, book| {
            let keep = now_ns - book.last_seen_ns <= ttl_ns;
            if !keep {
                mark_dirty(dirty, book.partition);
            }
            keep
        });
        before - self.books.len()
    }

    /// Restores the matches of a checkpoint (after a restart), as seen at `now_ns`.
    pub fn restore(&mut self, checkpoint: &EngineCheckpoint, now_ns: i64) {
        for snapshot in &checkpoint.matches {
            let mut book = MatchBook::restore(snapshot, self.match_minutes, checkpoint.partition);
            book.last_seen_ns = now_ns;
            self.books.insert(snapshot.match_id.clone(), book);
            self.counters.restored_matches += 1;
        }
    }
}

fn mark_dirty(dirty: &mut Vec<bool>, partition: i32) {
    let Ok(index) = usize::try_from(partition) else {
        return;
    };
    if index >= dirty.len() {
        dirty.resize(index + 1, false);
    }
    dirty[index] = true;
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
