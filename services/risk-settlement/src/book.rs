//! Every match risk follows, folded from `match.events`, `markets.control` and
//! `prices.updates` (ADR 0012 item 2).

use std::collections::HashMap;

use odds_proto::Timestamp;
use odds_proto::v1::{MarketState, MarketStatus, MatchEvent, MatchEventType, PriceUpdate};
use serde::Serialize;

use crate::domain::{MatchState, Phase, StateTimeline};
use crate::store::MatchRow;

pub fn ns_of(timestamp: Option<&Timestamp>) -> i64 {
    timestamp.map_or(0, |t| t.seconds * 1_000_000_000 + i64::from(t.nanos))
}

/// One match: its state, its market states over time and the facts for its Postgres row.
#[derive(Debug, Clone, Default)]
pub struct Tracked {
    pub state: MatchState,
    pub timeline: StateTimeline,
    pub home_team: String,
    pub away_team: String,
    pub kickoff_at_s: f64,
    pub last_sequence: u64,
    pub priced_selections: usize,
}

impl Tracked {
    fn row(&self) -> MatchRow {
        MatchRow {
            match_id: self.state.match_id.clone(),
            home_team: self.home_team.clone(),
            away_team: self.away_team.clone(),
            kickoff_at_s: self.kickoff_at_s,
            status: match self.state.phase {
                Phase::PreMatch => "SCHEDULED",
                Phase::Live => "LIVE",
                Phase::Finished => "FINISHED",
                Phase::Abandoned => "ABANDONED",
            },
            home_score: self.state.home_goals,
            away_score: self.state.away_goals,
        }
    }
}

/// What `/internal/matches/{id}` shows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MatchView {
    pub match_id: String,
    pub phase: Phase,
    pub home_goals: u32,
    pub away_goals: u32,
    pub played: usize,
    pub state: &'static str,
    pub priced_selections: usize,
}

#[derive(Debug, Default)]
pub struct Book {
    matches: HashMap<String, Tracked>,
}

impl Book {
    /// Applies an event once (by sequence); returns the match row when it must be written.
    pub fn on_event(&mut self, event: &MatchEvent) -> Option<MatchRow> {
        let at_s = ns_of(event.occurred_at.as_ref()) as f64 / 1e9;
        let mut created = false;
        let tracked = self
            .matches
            .entry(event.match_id.clone())
            .or_insert_with(|| {
                created = true;
                Tracked {
                    state: MatchState::new(&event.match_id),
                    kickoff_at_s: at_s,
                    ..Tracked::default()
                }
            });
        if !created && event.sequence <= tracked.last_sequence {
            return None;
        }
        tracked.last_sequence = event.sequence;
        tracked.state.last_seen_ns = ns_of(event.occurred_at.as_ref());
        if !event.home_team_id.is_empty() {
            tracked.home_team.clone_from(&event.home_team_id);
            tracked.away_team.clone_from(&event.away_team_id);
        }
        tracked.state.apply_event(event);
        let kind = MatchEventType::try_from(event.r#type).unwrap_or(MatchEventType::Unspecified);
        if kind == MatchEventType::KickOff {
            tracked.kickoff_at_s = at_s;
        }
        let write = created
            || matches!(
                kind,
                MatchEventType::KickOff
                    | MatchEventType::Goal
                    | MatchEventType::VarReviewEnded
                    | MatchEventType::FullTime
                    | MatchEventType::Abandoned
            );
        (write && !tracked.home_team.is_empty()).then(|| tracked.row())
    }

    /// A command, from the engine or a trader, at the time it was issued.
    pub fn on_status(&mut self, status: &MarketStatus) {
        let state = MarketState::try_from(status.state).unwrap_or(MarketState::Unspecified);
        if state == MarketState::Unspecified {
            return;
        }
        let tracked = self
            .matches
            .entry(status.match_id.clone())
            .or_insert_with(|| Tracked {
                state: MatchState::new(&status.match_id),
                ..Tracked::default()
            });
        tracked
            .timeline
            .push(ns_of(status.changed_at.as_ref()), state);
    }

    /// Prices at the time the engine published them.
    pub fn on_price(&mut self, update: &PriceUpdate) {
        let tracked = self
            .matches
            .entry(update.match_id.clone())
            .or_insert_with(|| Tracked {
                state: MatchState::new(&update.match_id),
                ..Tracked::default()
            });
        tracked
            .state
            .apply_price(update, ns_of(update.published_at.as_ref()));
        tracked.priced_selections += update.prices.len();
    }

    pub fn get(&self, match_id: &str) -> Option<&Tracked> {
        self.matches.get(match_id)
    }

    pub fn view(&self, match_id: &str) -> Option<MatchView> {
        let tracked = self.matches.get(match_id)?;
        Some(MatchView {
            match_id: match_id.to_owned(),
            phase: tracked.state.phase,
            home_goals: tracked.state.home_goals,
            away_goals: tracked.state.away_goals,
            played: tracked.state.played.len(),
            state: tracked.timeline.current().as_str_name(),
            priced_selections: tracked.priced_selections,
        })
    }

    /// Forgets matches that ended more than `retain_ns` ago; returns how many.
    pub fn evict(&mut self, now_ns: i64, retain_ns: i64) -> usize {
        let before = self.matches.len();
        self.matches.retain(|_, tracked| {
            !matches!(tracked.state.phase, Phase::Finished | Phase::Abandoned)
                || now_ns - tracked.state.last_seen_ns < retain_ns
        });
        before - self.matches.len()
    }

    pub fn len(&self) -> usize {
        self.matches.len()
    }

    pub fn is_empty(&self) -> bool {
        self.matches.is_empty()
    }
}

#[cfg(test)]
mod tests;
