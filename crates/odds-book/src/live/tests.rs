use std::collections::BTreeMap;

use odds_proto::v1::{
    MarketKey, MarketState, MarketStatus, MarketType, PriceUpdate, SelectionPrice,
};
use pbjson_types::Timestamp;
use proptest::prelude::*;

use super::*;
use crate::format::{StoredBook, selection_field};

const MATCH: &str = "m-1";
/// (market, line, selection) of the selections in the tests.
const SELECTIONS: [(MarketType, f64, &str); 5] = [
    (MarketType::MatchResult, 0.0, "HOME"),
    (MarketType::MatchResult, 0.0, "DRAW"),
    (MarketType::MatchResult, 0.0, "AWAY"),
    (MarketType::TotalGoals, 2.5, "OVER"),
    (MarketType::TotalGoals, 2.5, "UNDER"),
];

fn selection(index: usize, probability: f64) -> SelectionPrice {
    let (market, line, id) = SELECTIONS[index];
    SelectionPrice {
        market: Some(MarketKey {
            match_id: MATCH.into(),
            market_type: market as i32,
            line,
            player_id: String::new(),
        }),
        selection_id: id.into(),
        probability,
        odds: 0.95 / probability,
        state: MarketState::Open as i32,
        withdrawn: false,
    }
}

fn update(sequence: u64, is_snapshot: bool, prices: Vec<SelectionPrice>) -> PriceUpdate {
    PriceUpdate {
        match_id: MATCH.into(),
        sequence,
        is_snapshot,
        prices,
        ..PriceUpdate::default()
    }
}

fn full(sequence: u64, probability: f64) -> PriceUpdate {
    update(
        sequence,
        true,
        (0..SELECTIONS.len())
            .map(|i| selection(i, probability))
            .collect(),
    )
}

fn status(state: MarketState, at_ns: i64, origin: &str) -> MarketStatus {
    MarketStatus {
        match_id: MATCH.into(),
        state: state as i32,
        changed_at: Some(Timestamp {
            seconds: at_ns / 1_000_000_000,
            nanos: (at_ns % 1_000_000_000) as i32,
        }),
        origin: origin.into(),
        ..MarketStatus::default()
    }
}

/// What the engine's book looks like after each message: the reference the API must reach.
#[derive(Debug, Clone, Default)]
struct Engine {
    sequence: u64,
    selections: BTreeMap<String, SelectionPrice>,
    state: i32,
    state_at_ns: i64,
}

impl Engine {
    fn apply(&mut self, message: &Message) {
        match message {
            Message::Price(u) if u.state_change.is_some() => {
                let change = u.state_change.as_ref().unwrap();
                self.state = change.state;
                self.state_at_ns = changed_at_ns(change);
                self.sequence = u.sequence;
            }
            Message::Price(u) => {
                if u.is_snapshot {
                    self.selections.clear();
                }
                for p in &u.prices {
                    self.selections
                        .insert(selection_field(p).unwrap(), p.clone());
                }
                self.sequence = u.sequence;
            }
            Message::State(s) => {
                self.state = s.state;
                self.state_at_ns = changed_at_ns(s);
            }
        }
    }

    fn stored(&self) -> StoredBook {
        StoredBook {
            match_id: MATCH.into(),
            sequence: self.sequence,
            valid: true,
            state: self.state,
            state_at_ns: self.state_at_ns,
            selections: self.selections.values().cloned().collect(),
        }
    }
}

#[derive(Debug, Clone)]
enum Message {
    Price(PriceUpdate),
    State(MarketStatus),
}

fn feed(book: &mut LiveBook, messages: &[Message]) {
    for m in messages {
        match m {
            Message::Price(u) => {
                book.apply_price(u);
            }
            Message::State(s) => {
                book.apply_status(s);
            }
        }
    }
}

fn loaded(engine: &Engine) -> LiveBook {
    let mut book = LiveBook::default();
    book.load(engine.stored());
    book
}

#[test]
fn after_loading_only_the_next_delta_applies() {
    let mut engine = Engine::default();
    engine.apply(&Message::Price(full(5, 0.2)));
    let mut book = loaded(&engine);
    let api_sequence = book.get(MATCH).unwrap().sequence;
    assert_eq!(
        book.apply_price(&update(4, false, vec![selection(0, 0.3)])),
        PriceOutcome::Stale
    );
    assert_eq!(
        book.apply_price(&update(5, false, vec![selection(0, 0.3)])),
        PriceOutcome::Stale
    );
    let outcome = book.apply_price(&update(6, false, vec![selection(0, 0.4)]));
    assert_eq!(
        outcome,
        PriceOutcome::Delta {
            sequence: api_sequence + 1,
            changed: vec![selection(0, 0.4)]
        }
    );
    assert_eq!(book.get(MATCH).unwrap().selections.len(), SELECTIONS.len());
}

#[test]
fn a_gap_stops_serving_the_match_until_the_next_snapshot() {
    let mut book = LiveBook::default();
    book.apply_price(&full(1, 0.2));
    assert_eq!(
        book.apply_price(&update(3, false, vec![selection(0, 0.3)])),
        PriceOutcome::Gap
    );
    assert!(!book.get(MATCH).unwrap().valid);
    assert!(book.valid_match_ids().is_empty());
    assert_eq!(
        book.apply_price(&update(4, false, vec![selection(0, 0.4)])),
        PriceOutcome::Ignored
    );
    assert!(matches!(
        book.apply_price(&full(5, 0.25)),
        PriceOutcome::Snapshot { .. }
    ));
    assert_eq!(book.valid_match_ids(), vec![MATCH]);
    assert!(matches!(
        book.apply_price(&update(6, false, vec![selection(1, 0.3)])),
        PriceOutcome::Delta { .. }
    ));
}

#[test]
fn a_book_stored_invalid_is_not_served_until_a_snapshot() {
    let mut engine = Engine::default();
    engine.apply(&Message::Price(full(8, 0.2)));
    let mut stored = engine.stored();
    stored.valid = false;
    let mut book = LiveBook::default();
    book.load(stored);
    assert!(book.valid_match_ids().is_empty());
    assert_eq!(
        book.apply_price(&update(9, false, vec![selection(0, 0.3)])),
        PriceOutcome::Ignored
    );
    assert!(matches!(
        book.apply_price(&full(10, 0.2)),
        PriceOutcome::Snapshot { .. }
    ));
    assert_eq!(book.valid_match_ids(), vec![MATCH]);
}

#[test]
fn the_snapshot_after_an_engine_restart_wins_even_with_a_lower_sequence() {
    let mut book = LiveBook::default();
    book.apply_price(&full(1, 0.2));
    for s in 2..=12 {
        book.apply_price(&update(
            s,
            false,
            vec![selection(0, 0.2 + s as f64 / 100.0)],
        ));
    }
    // The engine restored a checkpoint taken at sequence 10 and starts over at 11.
    assert!(matches!(
        book.apply_price(&full(11, 0.21)),
        PriceOutcome::Snapshot { .. }
    ));
    assert!(matches!(
        book.apply_price(&update(12, false, vec![selection(2, 0.5)])),
        PriceOutcome::Delta { .. }
    ));
    let m = book.get(MATCH).unwrap();
    assert_eq!(m.engine_sequence, 12);
    assert_eq!(
        m.selections[&selection_field(&selection(0, 0.0)).unwrap()].probability,
        0.21
    );
}

#[test]
fn states_follow_their_time_whoever_sent_them() {
    let mut book = LiveBook::default();
    book.apply_price(&full(1, 0.2));
    let t = 1_700_000_000_000_000_000;
    assert!(matches!(
        book.apply_status(&status(MarketState::Suspended, t, "pricing-engine")),
        StateOutcome::Changed { .. }
    ));
    assert_eq!(
        book.apply_status(&status(MarketState::Open, t - 1, "trading-console")),
        StateOutcome::Stale
    );
    assert_eq!(
        book.apply_status(&status(MarketState::Suspended, t, "pricing-engine")),
        StateOutcome::Stale
    );
    assert!(matches!(
        book.apply_status(&status(MarketState::Open, t + 5, "trading-console")),
        StateOutcome::Changed { .. }
    ));
    assert_eq!(book.get(MATCH).unwrap().state, MarketState::Open as i32);
}

#[test]
fn every_message_to_the_clients_takes_the_next_api_sequence() {
    let mut book = LiveBook::default();
    let t = 1_700_000_000_000_000_000;
    let mut sequences = Vec::new();
    if let PriceOutcome::Snapshot { sequence } = book.apply_price(&full(1, 0.2)) {
        sequences.push(sequence)
    }
    if let StateOutcome::Changed { sequence } =
        book.apply_status(&status(MarketState::Suspended, t, "pricing-engine"))
    {
        sequences.push(sequence)
    }
    if let PriceOutcome::Delta { sequence, .. } =
        book.apply_price(&update(2, false, vec![selection(0, 0.3)]))
    {
        sequences.push(sequence)
    }
    book.apply_price(&update(2, false, vec![selection(0, 0.3)])); // stale: no number
    if let StateOutcome::Changed { sequence } =
        book.apply_status(&status(MarketState::Open, t + 1, "pricing-engine"))
    {
        sequences.push(sequence)
    }
    assert_eq!(sequences, vec![1, 2, 3, 4]);
}

#[test]
fn a_state_of_a_match_not_yet_served_is_kept_for_its_snapshot() {
    let mut book = LiveBook::default();
    let t = 1_700_000_000_000_000_000;
    assert_eq!(
        book.apply_status(&status(MarketState::Suspended, t, "pricing-engine")),
        StateOutcome::Stored
    );
    book.apply_price(&full(1, 0.2));
    assert_eq!(
        book.get(MATCH).unwrap().state,
        MarketState::Suspended as i32
    );
}

#[derive(Debug, Clone)]
enum Op {
    Delta(Vec<(usize, f64)>),
    Snapshot(f64),
    Restart(u64, f64),
    State(bool, i64),
    EngineState(bool, i64),
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    let op = prop_oneof![
        6 => prop::collection::vec((0..SELECTIONS.len(), 0.01f64..0.95), 1..4).prop_map(Op::Delta),
        1 => (0.01f64..0.95).prop_map(Op::Snapshot),
        1 => (0u64..4, 0.01f64..0.95).prop_map(|(back, p)| Op::Restart(back, p)),
        2 => (any::<bool>(), 1i64..5_000_000).prop_map(|(open, dt)| Op::State(open, dt)),
        2 => (any::<bool>(), 1i64..5_000_000).prop_map(|(open, dt)| Op::EngineState(open, dt)),
    ];
    prop::collection::vec(op, 0..60)
}

/// The engine's stream: a first snapshot, then deltas, snapshots, restarts (the sequence
/// goes back and starts over with a snapshot) and state commands.
fn messages(ops: &[Op]) -> Vec<Message> {
    let mut out = vec![Message::Price(full(1, 0.2))];
    let (mut sequence, mut at) = (1u64, 1_700_000_000_000_000_000i64);
    for op in ops {
        match op {
            Op::Delta(changes) => {
                sequence += 1;
                let prices = changes.iter().map(|(i, p)| selection(*i, *p)).collect();
                out.push(Message::Price(update(sequence, false, prices)));
            }
            Op::Snapshot(p) => {
                sequence += 1;
                out.push(Message::Price(full(sequence, *p)));
            }
            Op::Restart(back, p) => {
                sequence = sequence.saturating_sub(*back).max(1) + 1;
                out.push(Message::Price(full(sequence, *p)));
            }
            Op::State(open, dt) => {
                at += dt;
                let state = if *open {
                    MarketState::Open
                } else {
                    MarketState::Suspended
                };
                out.push(Message::State(status(state, at, "trading-console")));
            }
            Op::EngineState(open, dt) => {
                at += dt;
                sequence += 1;
                let state = if *open {
                    MarketState::Open
                } else {
                    MarketState::Suspended
                };
                out.push(Message::Price(state_update(sequence, state, at)));
            }
        }
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Valkey holds the engine's book after message `k`; the API read the topics from
    /// message `j <= k` (the lookback covers Valkey's delay). The API ends up with exactly the
    /// engine's book, valid.
    #[test]
    fn start_up_from_any_point_matches_the_engine(plan in ops(), k_pick in any::<prop::sample::Index>(), j_pick in any::<prop::sample::Index>()) {
        let stream = messages(&plan);
        let k = k_pick.index(stream.len() + 1);
        let j = j_pick.index(k + 1);
        let mut engine = Engine::default();
        for m in &stream[..k] {
            engine.apply(m);
        }
        let mut book = if k == 0 { LiveBook::default() } else { loaded(&engine) };
        feed(&mut book, &stream[j..]);
        for m in &stream[k..] {
            engine.apply(m);
        }
        let live = book.get(MATCH).expect("the match is known");
        prop_assert!(live.valid);
        prop_assert_eq!(live.engine_sequence, engine.sequence);
        prop_assert_eq!(&live.selections, &engine.selections);
        prop_assert_eq!(live.state, engine.state);
        prop_assert_eq!(live.state_at_ns, engine.state_at_ns);
    }

    /// If the reading starts after Valkey's position and a delta was missed, the match is not
    /// served until a snapshot: never a stale book that looks current (no restarts here, so
    /// sequence numbers alone reveal the gap) and the second look at Valkey repairs the rest.
    #[test]
    fn a_reading_that_starts_too_late_never_serves_a_wrong_book(plan in ops(), k_pick in any::<prop::sample::Index>(), gap in 1usize..4) {
        let plan: Vec<Op> = plan.into_iter().filter(|o| !matches!(o, Op::Restart(..))).collect();
        let stream = messages(&plan);
        let k = k_pick.index(stream.len()) + 1;
        let j = (k + gap).min(stream.len());
        let mut engine = Engine::default();
        for m in &stream[..k] {
            engine.apply(m);
        }
        let mut book = loaded(&engine);
        feed(&mut book, &stream[j..]);
        for m in &stream[k..] {
            engine.apply(m);
        }
        let live = book.get(MATCH).unwrap();
        let price_after = stream[j..].iter().any(|m| matches!(m, Message::Price(_)));
        if live.valid && price_after {
            // A later price update reveals any missed one by its sequence.
            prop_assert_eq!(&live.selections, &engine.selections);
            prop_assert_eq!(live.engine_sequence, engine.sequence);
        }
        // Missed updates with nothing after them, and missed state commands, show in no
        // sequence: the second look at Valkey (current by then) fixes both.
        book.reconcile(&engine.stored());
        let live = book.get(MATCH).unwrap();
        prop_assert!(live.valid);
        prop_assert_eq!(&live.selections, &engine.selections);
        prop_assert_eq!(live.engine_sequence, engine.sequence);
        prop_assert_eq!(live.state, engine.state);
        prop_assert_eq!(live.state_at_ns, engine.state_at_ns);
    }
}

#[test]
fn the_live_book_reads_back_as_the_stored_layout() {
    let mut engine = Engine::default();
    engine.apply(&Message::Price(full(4, 0.2)));
    engine.apply(&Message::State(status(
        MarketState::Suspended,
        1_700_000_000_000_000_007,
        "pricing-engine",
    )));
    let book = loaded(&engine);
    assert_eq!(book.stored(MATCH), Some(engine.stored()));
    assert_eq!(book.stored("unknown"), None);
}

#[test]
fn the_markets_touched_by_a_delta_come_back_whole() {
    let mut book = LiveBook::default();
    book.apply_price(&full(1, 0.2));
    let m = book.get(MATCH).unwrap();
    let touched = m.markets_of(&[selection(1, 0.3), selection(4, 0.3), selection(0, 0.3)]);
    let ids: Vec<Vec<&str>> = touched
        .iter()
        .map(|market| market.iter().map(|s| s.selection_id.as_str()).collect())
        .collect();
    // Match result (touched twice, returned once) and total goals 2.5, each with every selection.
    assert_eq!(
        ids,
        vec![vec!["AWAY", "DRAW", "HOME"], vec!["OVER", "UNDER"]]
    );
}

fn state_update(sequence: u64, state: MarketState, at_ns: i64) -> PriceUpdate {
    PriceUpdate {
        state_change: Some(status(state, at_ns, "pricing-engine")),
        ..update(sequence, false, vec![])
    }
}

#[test]
fn engine_states_in_the_price_stream_keep_the_engine_order() {
    let mut book = LiveBook::default();
    let t = 1_700_000_000_000_000_000;
    assert!(matches!(
        book.apply_price(&full(1, 0.2)),
        PriceOutcome::Snapshot { sequence: 1 }
    ));
    assert_eq!(
        book.apply_price(&state_update(2, MarketState::Suspended, t)),
        PriceOutcome::State { sequence: 2 }
    );
    assert!(matches!(
        book.apply_price(&full(3, 0.25)),
        PriceOutcome::Snapshot { sequence: 3 }
    ));
    assert_eq!(
        book.apply_price(&state_update(4, MarketState::Open, t + 9)),
        PriceOutcome::State { sequence: 4 }
    );
    let m = book.get(MATCH).unwrap();
    assert_eq!(
        (m.engine_sequence, m.state, m.state_at_ns),
        (4, MarketState::Open as i32, t + 9)
    );
}

#[test]
fn a_state_already_known_moves_the_sequence_without_a_message() {
    let mut book = LiveBook::default();
    let t = 1_700_000_000_000_000_000;
    book.apply_price(&full(1, 0.2));
    // A trader suspends on markets.control; the engine echoes it in the price stream.
    assert!(matches!(
        book.apply_status(&status(MarketState::Suspended, t, "trading-console")),
        StateOutcome::Changed { .. }
    ));
    let api_sequence = book.get(MATCH).unwrap().sequence;
    assert_eq!(
        book.apply_price(&state_update(2, MarketState::Suspended, t + 5)),
        PriceOutcome::Stale
    );
    let m = book.get(MATCH).unwrap();
    assert_eq!(
        (m.engine_sequence, m.sequence, m.state_at_ns),
        (2, api_sequence, t + 5)
    );
    assert!(
        matches!(
            book.apply_price(&update(3, false, vec![selection(0, 0.3)])),
            PriceOutcome::Delta { .. }
        ),
        "no gap"
    );
}

#[test]
fn a_state_update_after_a_gap_still_sets_the_state() {
    let mut book = LiveBook::default();
    let t = 1_700_000_000_000_000_000;
    book.apply_price(&full(1, 0.2));
    assert_eq!(
        book.apply_price(&state_update(3, MarketState::Suspended, t)),
        PriceOutcome::Gap
    );
    let m = book.get(MATCH).unwrap();
    assert!(!m.valid);
    assert_eq!(
        m.state,
        MarketState::Suspended as i32,
        "the state is right even when the odds are not"
    );
}

#[test]
fn the_second_look_at_a_match_without_commands_sends_nothing() {
    // Found by the WebSocket test (ocorrência 31): the reconcile turned "no command" into
    // "no command" and the clients saw an OPEN out of nowhere.
    let mut engine = Engine::default();
    engine.apply(&Message::Price(full(1, 0.2)));
    let mut book = LiveBook::default();
    book.apply_price(&full(1, 0.2));
    let before = book.get(MATCH).unwrap().sequence;
    let (prices, state) = book.reconcile(&engine.stored());
    assert_eq!(prices, None);
    assert_eq!(state, StateOutcome::Stored);
    assert_eq!(book.get(MATCH).unwrap().sequence, before);
}

#[test]
fn a_first_open_is_not_news_to_the_clients() {
    // Without commands the clients already see the match open (ocorrência 26).
    let mut book = LiveBook::default();
    let t = 1_700_000_000_000_000_000;
    book.apply_price(&full(1, 0.2));
    let before = book.get(MATCH).unwrap().sequence;
    assert_eq!(
        book.apply_status(&status(MarketState::Open, t, "trading-console")),
        StateOutcome::Stored
    );
    let m = book.get(MATCH).unwrap();
    assert_eq!(
        (m.state, m.state_at_ns, m.sequence),
        (MarketState::Open as i32, t, before)
    );
    assert_eq!(
        book.apply_price(&state_update(2, MarketState::Open, t + 1)),
        PriceOutcome::Stale
    );
    assert!(matches!(
        book.apply_status(&status(MarketState::Suspended, t + 2, "trading-console")),
        StateOutcome::Changed { .. }
    ));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Every state message to the clients changes what they see: never an OPEN after OPEN.
    #[test]
    fn a_state_message_always_changes_what_the_client_sees(plan in ops()) {
        let mut book = LiveBook::default();
        for m in messages(&plan) {
            let shown_before = book.get(MATCH).map(|l| shown_state(l.state));
            let sent = match &m {
                Message::Price(u) => matches!(book.apply_price(u), PriceOutcome::State { .. }),
                Message::State(s) => matches!(book.apply_status(s), StateOutcome::Changed { .. }),
            };
            if sent {
                let shown_after = shown_state(book.get(MATCH).unwrap().state);
                prop_assert_ne!(Some(shown_after), shown_before);
            }
        }
    }
}

const S: i64 = 1_000_000_000;

fn at(ns: i64) -> Timestamp {
    Timestamp {
        seconds: ns / S,
        nanos: (ns % S) as i32,
    }
}

#[test]
fn matches_without_messages_for_the_ttl_are_dropped() {
    let mut book = LiveBook::default();
    let t = 1_700_000_000 * S;
    let mut quiet = full(1, 0.2);
    quiet.published_at = Some(at(t));
    book.apply_price(&quiet);
    let mut busy = full(1, 0.2);
    busy.match_id = "m-2".into();
    busy.published_at = Some(at(t));
    book.apply_price(&busy);
    // m-2 gets a state command later: that counts as activity too.
    let mut command = status(MarketState::Suspended, t + 50 * S, "trading-console");
    command.match_id = "m-2".into();
    book.apply_status(&command);
    assert_eq!(book.evict_idle(t + 60 * S, 30 * S), 1);
    assert!(book.get(MATCH).is_none());
    assert!(book.get("m-2").is_some());
}

#[test]
fn a_book_loaded_from_valkey_gets_a_whole_ttl_from_the_first_pass() {
    let mut engine = Engine::default();
    engine.apply(&Message::Price(full(1, 0.2)));
    let mut book = loaded(&engine);
    let now = 1_700_000_000 * S;
    assert_eq!(book.evict_idle(now, 30 * S), 0);
    assert_eq!(book.evict_idle(now + 29 * S, 30 * S), 0);
    assert_eq!(book.evict_idle(now + 30 * S, 30 * S), 1);
    assert_eq!(book.len(), 0);
}

#[test]
fn a_book_loaded_with_its_last_write_ages_from_that_write() {
    let mut engine = Engine::default();
    engine.apply(&Message::Price(full(1, 0.2)));
    let mut book = LiveBook::default();
    let now = 1_700_000_000 * S;
    book.load_at(engine.stored(), now - 25 * S);
    assert_eq!(book.evict_idle(now, 30 * S), 0);
    assert_eq!(book.evict_idle(now + 5 * S, 30 * S), 1);
}
