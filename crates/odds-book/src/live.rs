//! In-memory book of the distribution API (ADR 0011): every live match, kept current from
//! `prices.updates` and `markets.control`, with its own sequence towards the clients.
//!
//! Start-up without gaps: the API starts reading both topics a few seconds *before* now
//! (`lookback`), loads `odds:book:` from Valkey into this book and then applies everything
//! it read, in order. Whatever Valkey already holds is discarded by these rules:
//!
//! * a **snapshot always applies**: it replaces the whole book of the match. The engine's
//!   price sequence goes back after it restores a checkpoint (ADR 0010), so a snapshot with a
//!   lower sequence is still the newest truth;
//! * a **delta applies only as the next sequence**; one already seen is stale; one that skips
//!   numbers is a gap: the match becomes invalid (nothing is served) until the next snapshot,
//!   so a client never gets a stale book that looks current;
//! * a **state command applies by its time** (`changed_at`), because the engine and traders
//!   number their commands separately; an older one is stale.
//!
//! As long as the reading starts no later than Valkey's position, the result equals the
//! engine's book (property test `start_up_from_any_point_matches_the_engine`).

use std::collections::{BTreeMap, HashMap};

use odds_proto::v1::{MarketState, MarketStatus, PriceUpdate, SelectionPrice};
use pbjson_types::Timestamp;

use crate::format::{StoredBook, selection_field};

/// Book of one match.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveMatch {
    /// Last engine `PriceUpdate.sequence` applied.
    pub engine_sequence: u64,
    /// Every update since the last snapshot was applied; otherwise nothing is served.
    pub valid: bool,
    pub state: i32,
    pub state_at_ns: i64,
    /// Sequence of the messages this API instance sent about the match (ADR 0011, item 4).
    pub sequence: u64,
    /// Selections by Valkey field name (stable order).
    pub selections: BTreeMap<String, SelectionPrice>,
    /// Latest message time seen for the match (engine publication or state change), for
    /// dropping idle matches; 0 until the first message or eviction pass.
    pub last_activity_ns: i64,
}

impl LiveMatch {
    /// Every selection of each market the given selections belong to, from this book, in
    /// field order (one entry per market, however many of its selections were given).
    pub fn markets_of(&self, changed: &[SelectionPrice]) -> Vec<Vec<SelectionPrice>> {
        let mut prefixes: Vec<String> = changed
            .iter()
            .filter_map(selection_field)
            .filter_map(|field| {
                field
                    .rsplit_once('|')
                    .map(|(market, _)| format!("{market}|"))
            })
            .collect();
        prefixes.sort();
        prefixes.dedup();
        prefixes
            .iter()
            .map(|prefix| {
                self.selections
                    .range(prefix.clone()..)
                    .take_while(|(field, _)| field.starts_with(prefix.as_str()))
                    .map(|(_, selection)| selection.clone())
                    .collect()
            })
            .filter(|market: &Vec<SelectionPrice>| !market.is_empty())
            .collect()
    }
}

/// What a price update did to the book.
#[derive(Debug, Clone, PartialEq)]
pub enum PriceOutcome {
    /// Replaced the book: send the clients a snapshot with this API sequence.
    Snapshot { sequence: u64 },
    /// An engine state transition carried in the price stream (ADR 0011, item 3b) changed the
    /// state: send the clients a state change with this API sequence.
    State { sequence: u64 },
    /// Changed these selections: send the clients a delta with this API sequence.
    Delta {
        sequence: u64,
        changed: Vec<SelectionPrice>,
    },
    /// Already applied (start-up overlap or an engine replay).
    Stale,
    /// Numbers were skipped: the match is invalid until the next snapshot.
    Gap,
    /// The match is invalid and this is not a snapshot.
    Ignored,
}

/// What a state command did to the book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateOutcome {
    /// New state: send the clients a state change with this API sequence.
    Changed { sequence: u64 },
    /// Stored, but nothing is sent: the match is invalid, or the clients already see this
    /// state (a first OPEN, or "no command" read again; ocorrência 31).
    Stored,
    /// Older than (or the same as) the current state.
    Stale,
}

/// Counters for `/stats`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BookCounters {
    pub snapshots: u64,
    pub deltas: u64,
    pub stale: u64,
    pub gaps: u64,
    pub ignored: u64,
    pub states: u64,
}

/// Book of every match the API knows.
#[derive(Debug, Default)]
pub struct LiveBook {
    matches: HashMap<String, LiveMatch>,
    pub counters: BookCounters,
}

fn timestamp_ns(timestamp: Option<&Timestamp>) -> i64 {
    timestamp.map_or(0, |t| t.seconds * 1_000_000_000 + i64::from(t.nanos))
}

fn changed_at_ns(status: &MarketStatus) -> i64 {
    timestamp_ns(status.changed_at.as_ref())
}

fn touch(entry: &mut LiveMatch, at_ns: i64) {
    entry.last_activity_ns = entry.last_activity_ns.max(at_ns);
}

impl LiveBook {
    pub fn get(&self, match_id: &str) -> Option<&LiveMatch> {
        self.matches.get(match_id)
    }

    pub fn len(&self) -> usize {
        self.matches.len()
    }

    pub fn is_empty(&self) -> bool {
        self.matches.is_empty()
    }

    /// Matches that can be served (valid), in id order.
    pub fn valid_match_ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self
            .matches
            .iter()
            .filter(|(_, m)| m.valid)
            .map(|(id, _)| id.as_str())
            .collect();
        ids.sort_unstable();
        ids
    }

    /// The match in the Valkey layout (for inspection and for comparing with the engine's).
    pub fn stored(&self, match_id: &str) -> Option<StoredBook> {
        let m = self.matches.get(match_id)?;
        Some(StoredBook {
            match_id: match_id.to_owned(),
            sequence: m.engine_sequence,
            valid: m.valid,
            state: m.state,
            state_at_ns: m.state_at_ns,
            selections: m.selections.values().cloned().collect(),
        })
    }

    /// Loads a match from Valkey, replacing what the book had.
    pub fn load(&mut self, stored: StoredBook) {
        self.load_at(stored, 0);
    }

    /// [`Self::load`], with the time the key was last written (0 = unknown): the match counts
    /// as active from then, for [`Self::evict_idle`].
    pub fn load_at(&mut self, stored: StoredBook, last_write_ns: i64) {
        let selections = stored
            .selections
            .into_iter()
            .filter_map(|p| Some((selection_field(&p)?, p)))
            .collect();
        let previous = self.matches.get(&stored.match_id).map_or(0, |m| m.sequence);
        self.matches.insert(
            stored.match_id,
            LiveMatch {
                engine_sequence: stored.sequence,
                valid: stored.valid,
                state: stored.state,
                state_at_ns: stored.state_at_ns,
                sequence: previous + 1,
                selections,
                last_activity_ns: last_write_ns.max(0),
            },
        );
    }

    /// Drops matches without any message for `ttl_ns` (the same idle time as the engine's),
    /// so the book holds the matches of the last hours, not every match ever seen. A match
    /// whose last message time is unknown (loaded from Valkey) gets a whole `ttl_ns` from the
    /// first pass. Returns how many were dropped.
    pub fn evict_idle(&mut self, now_ns: i64, ttl_ns: i64) -> usize {
        let before = self.matches.len();
        self.matches.retain(|_, m| {
            if m.last_activity_ns == 0 {
                m.last_activity_ns = now_ns;
            }
            now_ns.saturating_sub(m.last_activity_ns) < ttl_ns
        });
        before - self.matches.len()
    }

    pub fn apply_price(&mut self, update: &PriceUpdate) -> PriceOutcome {
        if let Some(change) = &update.state_change {
            return self.apply_state_update(update, change);
        }
        let entry = self.matches.entry(update.match_id.clone()).or_default();
        touch(entry, timestamp_ns(update.published_at.as_ref()));
        if update.is_snapshot {
            entry.selections.clear();
            for price in &update.prices {
                if let Some(field) = selection_field(price) {
                    entry.selections.insert(field, price.clone());
                }
            }
            entry.valid = true;
            entry.engine_sequence = update.sequence;
            entry.sequence += 1;
            self.counters.snapshots += 1;
            PriceOutcome::Snapshot {
                sequence: entry.sequence,
            }
        } else if update.sequence <= entry.engine_sequence {
            self.counters.stale += 1;
            PriceOutcome::Stale
        } else if update.sequence != entry.engine_sequence + 1 {
            entry.valid = false;
            entry.engine_sequence = update.sequence;
            self.counters.gaps += 1;
            PriceOutcome::Gap
        } else if !entry.valid {
            entry.engine_sequence = update.sequence;
            self.counters.ignored += 1;
            PriceOutcome::Ignored
        } else {
            for price in &update.prices {
                if let Some(field) = selection_field(price) {
                    entry.selections.insert(field, price.clone());
                }
            }
            entry.engine_sequence = update.sequence;
            entry.sequence += 1;
            self.counters.deltas += 1;
            PriceOutcome::Delta {
                sequence: entry.sequence,
                changed: update.prices.clone(),
            }
        }
    }

    pub fn apply_status(&mut self, status: &MarketStatus) -> StateOutcome {
        self.apply_state(&status.match_id, status.state, changed_at_ns(status))
    }

    /// Second look at Valkey, once, after the lookback has passed at start-up. A reading that
    /// started too late can miss updates that no later message reveals (none came yet) and
    /// state commands, which carry no price sequence. Valkey is current by then, so:
    /// * if it holds a valid book ahead of ours (or as far as ours when ours is invalid after a
    ///   gap), ours is replaced by it (a snapshot for the clients);
    /// * its state wins if it is newer by time.
    ///
    /// Only at start-up: an engine restart at that very moment lowers the sequence and could
    /// make an old Valkey book look ahead (ADR 0011).
    pub fn reconcile(&mut self, stored: &StoredBook) -> (Option<PriceOutcome>, StateOutcome) {
        let ahead = stored.valid
            && self.matches.get(&stored.match_id).is_none_or(|m| {
                stored.sequence > m.engine_sequence
                    || (!m.valid && stored.sequence >= m.engine_sequence)
            });
        let prices = ahead.then(|| {
            let entry = self.matches.entry(stored.match_id.clone()).or_default();
            entry.selections = stored
                .selections
                .iter()
                .filter_map(|p| Some((selection_field(p)?, p.clone())))
                .collect();
            entry.engine_sequence = stored.sequence;
            entry.valid = true;
            entry.sequence += 1;
            self.counters.snapshots += 1;
            PriceOutcome::Snapshot {
                sequence: entry.sequence,
            }
        });
        let state = self.apply_state(&stored.match_id, stored.state, stored.state_at_ns);
        (prices, state)
    }

    /// A price-stream update that carries a state transition and no prices: it takes its
    /// place in the price sequence like a delta, and sets the state by time.
    fn apply_state_update(&mut self, update: &PriceUpdate, change: &MarketStatus) -> PriceOutcome {
        let entry = self.matches.entry(update.match_id.clone()).or_default();
        if update.sequence <= entry.engine_sequence {
            self.counters.stale += 1;
            return PriceOutcome::Stale;
        }
        let gap = update.sequence != entry.engine_sequence + 1;
        entry.engine_sequence = update.sequence;
        if gap {
            entry.valid = false;
            self.counters.gaps += 1;
        }
        let outcome = self.apply_state(&update.match_id, change.state, changed_at_ns(change));
        match outcome {
            _ if gap => PriceOutcome::Gap,
            StateOutcome::Changed { sequence } => PriceOutcome::State { sequence },
            StateOutcome::Stored => PriceOutcome::Ignored,
            StateOutcome::Stale => PriceOutcome::Stale,
        }
    }

    fn apply_state(&mut self, match_id: &str, state: i32, at: i64) -> StateOutcome {
        let entry = self.matches.entry(match_id.to_owned()).or_default();
        touch(entry, at);
        let unknown = entry.state == MarketState::Unspecified as i32;
        if !unknown && at <= entry.state_at_ns {
            return StateOutcome::Stale;
        }
        if !unknown && state == entry.state {
            // Same state, newer time (e.g. the engine echoing a trader's command): keep the
            // time, send nothing.
            entry.state_at_ns = at;
            return StateOutcome::Stale;
        }
        let news = shown_state(state) != shown_state(entry.state);
        entry.state = state;
        entry.state_at_ns = at;
        self.counters.states += 1;
        if !entry.valid || !news {
            return StateOutcome::Stored;
        }
        entry.sequence += 1;
        StateOutcome::Changed {
            sequence: entry.sequence,
        }
    }
}

/// The state clients see: a match without any command yet is open (ocorrência 26).
pub fn shown_state(state: i32) -> i32 {
    if state == MarketState::Unspecified as i32 {
        MarketState::Open as i32
    } else {
        state
    }
}

#[cfg(test)]
mod tests;
