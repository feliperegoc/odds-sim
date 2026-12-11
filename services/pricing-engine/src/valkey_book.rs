//! Current book of every live match as it should look in Valkey (ADR 0011), kept by the
//! Valkey sink task, off the critical path.
//!
//! The sink drains its queue into this cache and writes only what changed, one atomic
//! transaction per match, so `_sequence`, `_state` and the selections always agree. After a
//! Valkey outage every match is rewritten in full. A sequence gap (an update the sink never
//! got) marks the match `_valid = 0` until the next snapshot, so a reader never takes a stale
//! book for a current one.
//!
//! Layout of `odds:book:<match_id>` (a hash):
//! - one field per selection, `<MARKET>|<line>|<player_id>|<selection_id>`, with the value
//!   `<fair probability>;<odds>;<withdrawn 0|1>` (numbers in shortest round-trip form);
//! - `_sequence`: last `PriceUpdate.sequence` applied;
//! - `_valid`: `1` when every update since the last snapshot was applied, else `0`;
//! - `_state`: market state shared by the match (`MARKET_STATE_OPEN`, ...);
//! - `_state_at_ns`: `changed_at` of the command that set `_state`, in Unix nanoseconds.
//!   State commands come from the engine and from traders with separate sequences, so the
//!   latest `changed_at` wins.

use std::collections::{HashMap, HashSet};

use odds_proto::v1::{MarketState, MarketStatus, MarketType, PriceUpdate, SelectionPrice};

/// Prefix of the Valkey key of a match.
pub const KEY_PREFIX: &str = "odds:book:";

/// One atomic write: optionally delete the key, then set these fields.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchWrite {
    pub key: String,
    pub replace: bool,
    pub fields: Vec<(String, String)>,
}

#[derive(Debug, Default)]
struct CachedMatch {
    sequence: u64,
    valid: bool,
    state: i32,
    state_at_ns: i64,
    selections: HashMap<String, String>,
    dirty: HashSet<String>,
    meta_dirty: bool,
    replace: bool,
    last_seen_ns: i64,
}

/// Merged book of every match the sink has seen.
#[derive(Debug, Default)]
pub struct BookCache {
    matches: HashMap<String, CachedMatch>,
}

fn market_name(value: i32) -> &'static str {
    MarketType::try_from(value)
        .map_or("MARKET_TYPE_UNSPECIFIED", |m| m.as_str_name())
        .trim_start_matches("MARKET_TYPE_")
}

/// Field name of a selection.
pub fn selection_field(price: &SelectionPrice) -> Option<String> {
    let m = price.market.as_ref()?;
    Some(format!(
        "{}|{}|{}|{}",
        market_name(m.market_type),
        m.line,
        m.player_id,
        price.selection_id
    ))
}

/// Value of a selection; `f64` Display is the shortest text that parses back to the same bits.
pub fn selection_value(price: &SelectionPrice) -> String {
    format!(
        "{};{};{}",
        price.probability,
        price.odds,
        u8::from(price.withdrawn)
    )
}

fn timestamp_ns(status: &MarketStatus) -> i64 {
    status
        .changed_at
        .as_ref()
        .map_or(0, |t| t.seconds * 1_000_000_000 + i64::from(t.nanos))
}

fn is_final(state: i32) -> bool {
    [
        MarketState::Closed,
        MarketState::Settled,
        MarketState::Voided,
    ]
    .iter()
    .any(|s| *s as i32 == state)
}

impl BookCache {
    pub fn len(&self) -> usize {
        self.matches.len()
    }

    pub fn is_empty(&self) -> bool {
        self.matches.is_empty()
    }

    pub fn apply_price(&mut self, update: &PriceUpdate, now_ns: i64) {
        let entry = self.matches.entry(update.match_id.clone()).or_default();
        entry.last_seen_ns = now_ns;
        entry.meta_dirty = true;
        if update.is_snapshot {
            entry.selections.clear();
            entry.dirty.clear();
            entry.replace = true;
            entry.valid = true;
        } else if update.sequence != entry.sequence + 1 {
            entry.valid = false;
        }
        entry.sequence = update.sequence;
        for price in &update.prices {
            if let Some(field) = selection_field(price) {
                entry
                    .selections
                    .insert(field.clone(), selection_value(price));
                entry.dirty.insert(field);
            }
        }
    }

    pub fn apply_status(&mut self, status: &MarketStatus, now_ns: i64) {
        let at = timestamp_ns(status);
        let entry = self.matches.entry(status.match_id.clone()).or_default();
        entry.last_seen_ns = now_ns;
        if at >= entry.state_at_ns {
            entry.state = status.state;
            entry.state_at_ns = at;
            entry.meta_dirty = true;
        }
    }

    /// After a failed write the key may be in any state: rewrite every match in full.
    pub fn mark_all_for_rewrite(&mut self) {
        for entry in self.matches.values_mut() {
            entry.replace = true;
            entry.meta_dirty = true;
        }
    }

    /// Drops matches with no message for `ttl_ns` (the Valkey key expires on its own).
    pub fn evict_idle(&mut self, now_ns: i64, ttl_ns: i64) {
        self.matches
            .retain(|_, m| now_ns.saturating_sub(m.last_seen_ns) < ttl_ns);
    }

    /// Writes for everything that changed since the last call.
    pub fn take_writes(&mut self) -> Vec<MatchWrite> {
        let mut writes = Vec::new();
        for (match_id, entry) in &mut self.matches {
            if !entry.meta_dirty && entry.dirty.is_empty() && !entry.replace {
                continue;
            }
            let mut fields: Vec<(String, String)> = if entry.replace {
                entry
                    .selections
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            } else {
                entry
                    .dirty
                    .iter()
                    .filter_map(|k| entry.selections.get(k).map(|v| (k.clone(), v.clone())))
                    .collect()
            };
            fields.sort();
            let state = MarketState::try_from(entry.state)
                .unwrap_or(MarketState::Unspecified)
                .as_str_name();
            fields.extend([
                ("_sequence".to_owned(), entry.sequence.to_string()),
                ("_valid".to_owned(), u8::from(entry.valid).to_string()),
                ("_state".to_owned(), state.to_owned()),
                ("_state_at_ns".to_owned(), entry.state_at_ns.to_string()),
            ]);
            writes.push(MatchWrite {
                key: format!("{KEY_PREFIX}{match_id}"),
                replace: entry.replace,
                fields,
            });
            entry.dirty.clear();
            entry.meta_dirty = false;
            entry.replace = false;
        }
        writes.sort_by(|a, b| a.key.cmp(&b.key));
        writes
    }

    /// After a successful write: matches in a final state need no further writes.
    pub fn forget_finished(&mut self) {
        self.matches.retain(|_, m| !is_final(m.state));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use odds_proto::Timestamp;
    use odds_proto::v1::MarketKey;

    fn price(selection: &str, probability: f64, odds: f64) -> SelectionPrice {
        SelectionPrice {
            market: Some(MarketKey {
                match_id: "m".into(),
                market_type: MarketType::MatchResult as i32,
                line: 0.0,
                player_id: String::new(),
            }),
            selection_id: selection.into(),
            probability,
            odds,
            state: MarketState::Open as i32,
            withdrawn: false,
        }
    }

    fn update(sequence: u64, is_snapshot: bool, prices: Vec<SelectionPrice>) -> PriceUpdate {
        PriceUpdate {
            match_id: "m".into(),
            sequence,
            is_snapshot,
            prices,
            ..PriceUpdate::default()
        }
    }

    fn status(state: MarketState, at_ns: i64) -> MarketStatus {
        MarketStatus {
            match_id: "m".into(),
            state: state as i32,
            changed_at: Some(Timestamp {
                seconds: at_ns / 1_000_000_000,
                nanos: (at_ns % 1_000_000_000) as i32,
            }),
            ..MarketStatus::default()
        }
    }

    fn field<'a>(write: &'a MatchWrite, name: &str) -> Option<&'a str> {
        write
            .fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn a_snapshot_replaces_the_key_and_a_delta_writes_only_what_changed() {
        let mut cache = BookCache::default();
        cache.apply_price(
            &update(
                1,
                true,
                vec![price("HOME", 0.5, 1.9), price("AWAY", 0.3, 3.1)],
            ),
            0,
        );
        let first = cache.take_writes();
        assert_eq!(first.len(), 1);
        assert!(first[0].replace);
        assert_eq!(first[0].key, "odds:book:m");
        assert_eq!(field(&first[0], "MATCH_RESULT|0||HOME"), Some("0.5;1.9;0"));
        assert_eq!(field(&first[0], "_sequence"), Some("1"));
        assert_eq!(field(&first[0], "_valid"), Some("1"));

        cache.apply_price(&update(2, false, vec![price("HOME", 0.55, 1.8)]), 1);
        let second = cache.take_writes();
        assert!(!second[0].replace);
        assert_eq!(
            field(&second[0], "MATCH_RESULT|0||HOME"),
            Some("0.55;1.8;0")
        );
        assert_eq!(field(&second[0], "MATCH_RESULT|0||AWAY"), None);
        assert_eq!(field(&second[0], "_sequence"), Some("2"));

        assert!(cache.take_writes().is_empty(), "nothing changed");
    }

    #[test]
    fn a_gap_invalidates_the_match_until_the_next_snapshot() {
        let mut cache = BookCache::default();
        cache.apply_price(&update(1, true, vec![price("HOME", 0.5, 1.9)]), 0);
        cache.take_writes();
        cache.apply_price(&update(3, false, vec![price("HOME", 0.6, 1.6)]), 1);
        assert_eq!(field(&cache.take_writes()[0], "_valid"), Some("0"));
        cache.apply_price(&update(4, false, vec![price("HOME", 0.61, 1.6)]), 2);
        assert_eq!(
            field(&cache.take_writes()[0], "_valid"),
            Some("0"),
            "still unsure"
        );
        cache.apply_price(&update(5, true, vec![price("HOME", 0.62, 1.5)]), 3);
        let healed = cache.take_writes();
        assert!(healed[0].replace);
        assert_eq!(field(&healed[0], "_valid"), Some("1"));
    }

    #[test]
    fn a_match_first_seen_without_a_snapshot_is_not_valid() {
        let mut cache = BookCache::default();
        cache.apply_price(&update(7, false, vec![price("HOME", 0.5, 1.9)]), 0);
        assert_eq!(field(&cache.take_writes()[0], "_valid"), Some("0"));
    }

    #[test]
    fn the_latest_state_command_wins_whatever_its_origin() {
        let mut cache = BookCache::default();
        cache.apply_price(&update(1, true, vec![price("HOME", 0.5, 1.9)]), 0);
        cache.apply_status(&status(MarketState::Suspended, 2_000), 0);
        cache.apply_status(&status(MarketState::Open, 1_000), 0);
        let w = cache.take_writes();
        assert_eq!(field(&w[0], "_state"), Some("MARKET_STATE_SUSPENDED"));
        assert_eq!(field(&w[0], "_state_at_ns"), Some("2000"));
    }

    #[test]
    fn after_a_failed_write_every_match_is_rewritten_in_full() {
        let mut cache = BookCache::default();
        cache.apply_price(
            &update(
                1,
                true,
                vec![price("HOME", 0.5, 1.9), price("AWAY", 0.3, 3.1)],
            ),
            0,
        );
        cache.take_writes();
        cache.mark_all_for_rewrite();
        let w = cache.take_writes();
        assert!(w[0].replace);
        assert_eq!(field(&w[0], "MATCH_RESULT|0||AWAY"), Some("0.3;3.1;0"));
    }

    #[test]
    fn closed_matches_are_forgotten_only_after_a_successful_write() {
        let mut cache = BookCache::default();
        cache.apply_price(&update(1, true, vec![price("HOME", 0.5, 1.9)]), 0);
        cache.apply_status(&status(MarketState::Closed, 5), 0);
        assert_eq!(
            field(&cache.take_writes()[0], "_state"),
            Some("MARKET_STATE_CLOSED")
        );
        // The write failed: the closed state must be written again.
        cache.mark_all_for_rewrite();
        assert_eq!(
            field(&cache.take_writes()[0], "_state"),
            Some("MARKET_STATE_CLOSED")
        );
        cache.forget_finished();
        assert!(cache.is_empty());
    }

    #[test]
    fn idle_matches_are_evicted() {
        let mut cache = BookCache::default();
        cache.apply_price(&update(1, true, vec![price("HOME", 0.5, 1.9)]), 0);
        cache.evict_idle(10, 100);
        assert_eq!(cache.len(), 1);
        cache.evict_idle(100, 100);
        assert!(cache.is_empty());
    }

    #[test]
    fn probabilities_round_trip_exactly_through_the_text_value() {
        let p = 0.123_456_789_012_345_67_f64;
        let value = selection_value(&price("HOME", p, 1.01));
        let parsed: f64 = value.split(';').next().unwrap().parse().unwrap();
        assert_eq!(parsed.to_bits(), p.to_bits());
    }
}
