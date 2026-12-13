//! Fixtures of the matches the API knows: teams, score, clock and status, built from
//! `match.events` (ADR 0011). Every event carries the team ids, the score and the clock, so
//! the book rebuilds itself by reading the topic from `fixtures_lookback` before now; no
//! other store is needed.

use std::collections::HashMap;

use odds_proto::v1::{MatchEvent, MatchEventType};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FixtureStatus {
    /// Lineups announced, not kicked off.
    Scheduled,
    Live,
    Finished,
    Abandoned,
}

/// One match as listed by `GET /fixtures`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct Fixture {
    pub match_id: String,
    pub home_team_id: String,
    pub away_team_id: String,
    pub home_score: u32,
    pub away_score: u32,
    /// Match clock of the latest event, in seconds.
    pub clock_seconds: u32,
    pub status: FixtureStatus,
    /// Sequence of the latest event applied (events of a match are numbered by the feed).
    #[serde(skip)]
    pub last_sequence: u64,
    #[serde(skip)]
    last_seen_ns: i64,
}

#[derive(Debug, Default)]
pub struct FixtureBook {
    fixtures: HashMap<String, Fixture>,
}

impl FixtureBook {
    pub fn get(&self, match_id: &str) -> Option<&Fixture> {
        self.fixtures.get(match_id)
    }

    pub fn len(&self) -> usize {
        self.fixtures.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fixtures.is_empty()
    }

    /// Applies one event; returns false when it was already applied (replay or duplicate).
    pub fn apply(&mut self, event: &MatchEvent, now_ns: i64) -> bool {
        let kind = MatchEventType::try_from(event.r#type).unwrap_or(MatchEventType::Unspecified);
        let fixture = self
            .fixtures
            .entry(event.match_id.clone())
            .or_insert_with(|| Fixture {
                match_id: event.match_id.clone(),
                home_team_id: String::new(),
                away_team_id: String::new(),
                home_score: 0,
                away_score: 0,
                clock_seconds: 0,
                status: if kind == MatchEventType::LineupAnnounced {
                    FixtureStatus::Scheduled
                } else {
                    FixtureStatus::Live
                },
                last_sequence: 0,
                last_seen_ns: now_ns,
            });
        if event.sequence <= fixture.last_sequence {
            return false;
        }
        fixture.last_sequence = event.sequence;
        fixture.last_seen_ns = now_ns;
        if !event.home_team_id.is_empty() {
            fixture.home_team_id.clone_from(&event.home_team_id);
        }
        if !event.away_team_id.is_empty() {
            fixture.away_team_id.clone_from(&event.away_team_id);
        }
        fixture.home_score = event.home_score;
        fixture.away_score = event.away_score;
        fixture.clock_seconds = event.match_clock_seconds;
        fixture.status = match kind {
            MatchEventType::FullTime => FixtureStatus::Finished,
            MatchEventType::Abandoned => FixtureStatus::Abandoned,
            MatchEventType::LineupAnnounced => fixture.status,
            _ => FixtureStatus::Live,
        };
        true
    }

    /// Fixtures sorted by match id, optionally only those with `status`.
    pub fn list(&self, status: Option<FixtureStatus>) -> Vec<Fixture> {
        let mut out: Vec<Fixture> = self
            .fixtures
            .values()
            .filter(|f| status.is_none_or(|s| f.status == s))
            .cloned()
            .collect();
        out.sort_by(|a, b| a.match_id.cmp(&b.match_id));
        out
    }

    /// Drops fixtures without any event for longer than `ttl_ns`; returns how many.
    pub fn evict_idle(&mut self, now_ns: i64, ttl_ns: i64) -> usize {
        let before = self.fixtures.len();
        self.fixtures
            .retain(|_, f| now_ns.saturating_sub(f.last_seen_ns) <= ttl_ns);
        before - self.fixtures.len()
    }
}

#[cfg(test)]
mod tests;
