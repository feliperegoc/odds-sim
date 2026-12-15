//! Engine rules without Kafka: suspension before pricing, holds, reopening snapshots,
//! numbering, closing, voiding and checkpoint restore.

use live_control::allowed;
use odds_proto::v1::{
    MarketState, MarketStatus, MarketStatusReason, MatchEvent, MatchEventType, ModelParameters,
    PairRates, PlayerScoringShare, PriceUpdate, Team,
};
use pricing_core::PricingConfig;
use pricing_engine::engine::{ENGINE_ORIGIN, Engine, Outcome};
use proptest::prelude::*;

const MATCH: &str = "m-1";

fn params(model: &str) -> ModelParameters {
    ModelParameters {
        model_name: model.into(),
        version: "7".into(),
        algorithm: "dixon-coles".into(),
        rho: -0.03,
        pairs: vec![
            PairRates {
                home_team_id: "a".into(),
                away_team_id: "b".into(),
                home_rate: 1.6,
                away_rate: 1.1,
            },
            PairRates {
                home_team_id: "b".into(),
                away_team_id: "a".into(),
                home_rate: 1.4,
                away_rate: 1.3,
            },
        ],
        player_shares: vec![
            PlayerScoringShare {
                player_id: "a-09".into(),
                team_id: "a".into(),
                share: 0.3,
                appearances: 50,
            },
            PlayerScoringShare {
                player_id: "b-11".into(),
                team_id: "b".into(),
                share: 0.25,
                appearances: 50,
            },
        ],
        ..ModelParameters::default()
    }
}

fn event(
    sequence: u64,
    kind: MatchEventType,
    team: Team,
    clock: u32,
    score: (u32, u32),
) -> MatchEvent {
    MatchEvent {
        event_id: format!("e-{sequence}"),
        match_id: MATCH.into(),
        sequence,
        r#type: kind as i32,
        team: team as i32,
        match_clock_seconds: clock,
        home_score: score.0,
        away_score: score.1,
        home_team_id: "a".into(),
        away_team_id: "b".into(),
        ..MatchEvent::default()
    }
}

fn lineup(sequence: u64, team: Team, prefix: &str) -> MatchEvent {
    let mut e = event(sequence, MatchEventType::LineupAnnounced, team, 0, (0, 0));
    e.lineup_player_ids = (1..=11).map(|n| format!("{prefix}-{n:02}")).collect();
    e
}

fn engine() -> Engine {
    let mut engine = Engine::new(PricingConfig::default(), 0.001, 90.0, "odds-score-model");
    assert!(engine.handle_parameters(&params("odds-score-model")));
    engine
}

fn clock() -> i64 {
    1_700_000_000_000_000_000
}

/// Runs one event and returns (statuses emitted before pricing, outcome).
fn step(engine: &mut Engine, e: &MatchEvent) -> (Vec<MarketStatus>, Outcome) {
    let mut before = Vec::new();
    let out = engine.handle_event(e, Some(clock() - 500_000), 0, clock, |s, _| before.push(s));
    (before, out)
}

fn command(state: MarketState, origin: &str) -> MarketStatus {
    MarketStatus {
        match_id: MATCH.into(),
        state: state as i32,
        reason: MarketStatusReason::Manual as i32,
        origin: origin.into(),
        ..MarketStatus::default()
    }
}

/// Lineups and kick-off; returns the first snapshot, published pre-match once both lineups
/// are known (ADR 0012).
fn kick_off(engine: &mut Engine) -> PriceUpdate {
    step(engine, &lineup(1, Team::Home, "a"));
    let snapshot = step(engine, &lineup(2, Team::Away, "b"))
        .1
        .update
        .expect("pre-match snapshot");
    step(
        engine,
        &event(3, MatchEventType::KickOff, Team::Unspecified, 0, (0, 0)),
    );
    snapshot
}

fn states(statuses: &[MarketStatus]) -> Vec<MarketState> {
    statuses
        .iter()
        .map(|s| MarketState::try_from(s.state).unwrap())
        .collect()
}

#[test]
fn the_first_publication_is_a_numbered_snapshot_of_every_market() {
    let mut engine = engine();
    let snapshot = kick_off(&mut engine);
    assert!(snapshot.is_snapshot);
    assert_eq!(snapshot.sequence, 1);
    assert_eq!(snapshot.prices.len(), 3 + 10 + 14 + 2 + 4);
    assert!(
        snapshot
            .prices
            .iter()
            .all(|p| !p.withdrawn && p.odds >= 1.01)
    );
}

#[test]
fn a_goal_suspends_before_pricing_and_reopens_after_a_snapshot() {
    let mut engine = engine();
    kick_off(&mut engine);
    let (before, out) = step(
        &mut engine,
        &event(4, MatchEventType::Goal, Team::Home, 600, (1, 0)),
    );
    assert_eq!(states(&before), vec![MarketState::Suspended]);
    assert_eq!(before[0].reason, MarketStatusReason::Goal as i32);
    assert_eq!(before[0].origin, ENGINE_ORIGIN);
    let update = out.update.expect("repriced snapshot");
    assert!(
        update.is_snapshot && update.sequence == 3,
        "seq 2 is the SUSPENDED state update"
    );
    assert_eq!(states(&out.statuses_after), vec![MarketState::Open]);
    assert_eq!(
        out.statuses_after[0].reason,
        MarketStatusReason::Repriced as i32
    );
    assert_eq!(out.statuses_after[0].sequence, before[0].sequence + 1);
    assert!(out.suspended);
}

#[test]
fn a_penalty_holds_until_the_kick_and_publishes_nothing_meanwhile() {
    let mut engine = engine();
    kick_off(&mut engine);
    let (before, out) = step(
        &mut engine,
        &event(4, MatchEventType::PenaltyAwarded, Team::Away, 900, (0, 0)),
    );
    assert_eq!(states(&before), vec![MarketState::Suspended]);
    assert!(out.update.is_none() && out.statuses_after.is_empty());
    for (n, kind) in [(5, MatchEventType::Corner), (6, MatchEventType::YellowCard)] {
        let (b, o) = step(&mut engine, &event(n, kind, Team::Home, 930, (0, 0)));
        assert!(
            b.is_empty() && o.update.is_none(),
            "published while the penalty was pending"
        );
    }
    let (_, out) = step(
        &mut engine,
        &event(7, MatchEventType::Goal, Team::Away, 975, (0, 1)),
    );
    assert!(out.update.unwrap().is_snapshot);
    assert_eq!(states(&out.statuses_after), vec![MarketState::Open]);
}

#[test]
fn a_var_review_holds_until_it_ends() {
    let mut engine = engine();
    kick_off(&mut engine);
    let (before, _) = step(
        &mut engine,
        &event(
            4,
            MatchEventType::VarReviewStarted,
            Team::Home,
            1_000,
            (0, 0),
        ),
    );
    assert_eq!(states(&before), vec![MarketState::Suspended]);
    let (_, held) = step(
        &mut engine,
        &event(5, MatchEventType::Corner, Team::Home, 1_030, (0, 0)),
    );
    assert!(held.update.is_none());
    let (_, out) = step(
        &mut engine,
        &event(6, MatchEventType::VarReviewEnded, Team::Home, 1_090, (0, 0)),
    );
    assert!(out.update.unwrap().is_snapshot);
    assert_eq!(states(&out.statuses_after), vec![MarketState::Open]);
}

#[test]
fn a_trader_suspension_is_honoured_and_our_own_commands_are_ignored() {
    let mut engine = engine();
    kick_off(&mut engine);
    let mut emitted = Vec::new();
    engine.handle_status(
        &command(MarketState::Suspended, ENGINE_ORIGIN),
        clock,
        |s, _| emitted.push(s),
    );
    assert!(
        emitted.is_empty(),
        "the engine must ignore its own commands"
    );
    engine.handle_status(
        &command(MarketState::Suspended, "trading-console"),
        clock,
        |s, _| emitted.push(s),
    );
    assert_eq!(states(&emitted), vec![MarketState::Suspended]);
    let (_, goal) = step(
        &mut engine,
        &event(4, MatchEventType::Goal, Team::Home, 600, (1, 0)),
    );
    assert!(
        goal.update.is_none(),
        "a goal must not reopen a trader suspension"
    );
    let out = engine.handle_status(
        &command(MarketState::Open, "trading-console"),
        clock,
        |_, _| {},
    );
    assert!(out.update.unwrap().is_snapshot);
    assert_eq!(states(&out.statuses_after), vec![MarketState::Open]);
}

#[test]
fn full_time_closes_and_abandonment_voids() {
    let mut engine = engine();
    kick_off(&mut engine);
    step(
        &mut engine,
        &event(
            4,
            MatchEventType::VarReviewStarted,
            Team::Home,
            5_300,
            (0, 0),
        ),
    );
    let (before, out) = step(
        &mut engine,
        &event(
            5,
            MatchEventType::FullTime,
            Team::Unspecified,
            5_400,
            (0, 0),
        ),
    );
    assert_eq!(
        states(&before),
        vec![MarketState::Open, MarketState::Closed]
    );
    assert!(out.update.is_none(), "no prices at full time");
    assert_eq!(engine.live_matches(), 0);

    let mut abandoned = self::engine();
    kick_off(&mut abandoned);
    let (before, _) = step(
        &mut abandoned,
        &event(
            4,
            MatchEventType::Abandoned,
            Team::Unspecified,
            2_000,
            (0, 0),
        ),
    );
    assert_eq!(states(&before), vec![MarketState::Voided]);
}

#[test]
fn a_restored_engine_resumes_with_a_snapshot_and_keeps_holds() {
    let mut first = engine();
    kick_off(&mut first);
    step(
        &mut first,
        &event(4, MatchEventType::Goal, Team::Home, 600, (1, 0)),
    );
    first.handle_status(
        &command(MarketState::Suspended, "trading-console"),
        clock,
        |_, _| {},
    );
    let checkpoint = first.checkpoint(0, 42, clock());
    assert_eq!(checkpoint.next_offset, 42);
    assert_eq!(checkpoint.matches.len(), 1);

    let mut second = engine();
    second.restore(&checkpoint, clock());
    assert_eq!(
        second.book(MATCH).unwrap().snapshot(),
        first.book(MATCH).unwrap().snapshot()
    );
    let (_, held) = step(
        &mut second,
        &event(5, MatchEventType::Corner, Team::Away, 700, (1, 0)),
    );
    assert!(
        held.update.is_none(),
        "the trader hold must survive the restart"
    );
    let out = second.handle_status(
        &command(MarketState::Open, "trading-console"),
        clock,
        |_, _| {},
    );
    let update = out.update.unwrap();
    assert!(update.is_snapshot);
    assert_eq!(update.sequence, first.book(MATCH).unwrap().sequence + 1);
}

#[test]
fn parameters_of_another_model_are_ignored_and_no_rates_means_no_prices() {
    let mut engine = Engine::new(PricingConfig::default(), 0.001, 90.0, "odds-score-model");
    assert!(!engine.handle_parameters(&params("someone-else")));
    step(&mut engine, &lineup(1, Team::Home, "a"));
    let (_, out) = step(
        &mut engine,
        &event(2, MatchEventType::KickOff, Team::Unspecified, 0, (0, 0)),
    );
    assert!(out.update.is_none());
    assert_eq!(engine.counters.without_rates, 1);
}

#[derive(Debug, Clone)]
enum Input {
    Event(MatchEventType, bool),
    Trader(bool),
}

fn inputs() -> impl Strategy<Value = Vec<Input>> {
    let kinds = prop_oneof![
        Just(MatchEventType::Goal),
        Just(MatchEventType::Corner),
        Just(MatchEventType::RedCard),
        Just(MatchEventType::PenaltyAwarded),
        Just(MatchEventType::PenaltyMissed),
        Just(MatchEventType::VarReviewStarted),
        Just(MatchEventType::VarReviewEnded),
        Just(MatchEventType::PressureStarted),
    ];
    prop::collection::vec(
        prop_oneof![
            8 => (kinds, any::<bool>()).prop_map(|(k, home)| Input::Event(k, home)),
            1 => any::<bool>().prop_map(Input::Trader),
        ],
        1..120,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Commands only take rule-5 transitions and chain; prices never go out while the match
    /// is suspended; price and command sequences grow by one.
    #[test]
    fn random_matches_respect_states_holds_and_numbering(plan in inputs()) {
        let mut engine = engine();
        let mut price_seq = kick_off(&mut engine).sequence;
        let mut status_seq = 0u64;
        let mut state = MarketState::Open;
        let mut score = (0u32, 0u32);
        for (n, input) in plan.into_iter().enumerate() {
            let mut before = Vec::new();
            let mut state_updates = Vec::new();
            let out = match input {
                Input::Event(kind, home) => {
                    if kind == MatchEventType::Goal {
                        if home { score.0 += 1 } else { score.1 += 1 }
                    }
                    let team = if home { Team::Home } else { Team::Away };
                    let e = event(n as u64 + 10, kind, team, (60 * (n as u32 + 1)).min(5_399), score);
                    engine.handle_event(&e, None, 0, clock, |s, u| { before.push(s); state_updates.push(u) })
                }
                Input::Trader(suspend) => {
                    let target = if suspend { MarketState::Suspended } else { MarketState::Open };
                    engine.handle_status(&command(target, "trading-console"), clock, |s, u| { before.push(s); state_updates.push(u) })
                }
            };
            for command in before.iter().chain(out.statuses_after.iter()) {
                let to = MarketState::try_from(command.state).unwrap();
                prop_assert!(allowed(control(state), control(to)), "{state:?} -> {to:?}");
                prop_assert_eq!(command.sequence, status_seq + 1);
                status_seq = command.sequence;
                state = to;
            }
            // One ordered price stream: state updates before pricing, the update, the reopening.
            let reopened = !out.statuses_after.is_empty();
            let stream = state_updates
                .iter()
                .chain(out.update.iter())
                .chain(out.state_updates_after.iter());
            for update in stream {
                prop_assert_eq!(update.sequence, price_seq + 1);
                price_seq = update.sequence;
                if update.state_change.is_some() {
                    prop_assert!(update.prices.is_empty(), "a state update carries no prices");
                } else {
                    prop_assert!(state == MarketState::Open || reopened, "price published while suspended");
                }
            }
            prop_assert_eq!(out.statuses_after.len(), out.state_updates_after.len());
        }
    }
}

fn control(state: MarketState) -> live_control::State {
    match state {
        MarketState::Suspended => live_control::State::Suspended,
        MarketState::Closed => live_control::State::Closed,
        MarketState::Settled => live_control::State::Settled,
        MarketState::Voided => live_control::State::Voided,
        _ => live_control::State::Open,
    }
}

#[test]
fn the_reopening_is_stamped_after_the_repriced_snapshot() {
    use std::cell::Cell;
    let ticks = Cell::new(clock());
    let advancing = || {
        ticks.set(ticks.get() + 1_000);
        ticks.get()
    };
    let mut engine = engine();
    kick_off(&mut engine);
    let goal = event(4, MatchEventType::Goal, Team::Home, 600, (1, 0));
    let mut before = Vec::new();
    let out = engine.handle_event(&goal, None, 0, advancing, |s, _| before.push(s));
    let stamp = |t: &odds_proto::Timestamp| t.seconds * 1_000_000_000 + i64::from(t.nanos);
    let suspended = stamp(before[0].changed_at.as_ref().unwrap());
    let repriced = stamp(out.update.as_ref().unwrap().published_at.as_ref().unwrap());
    let reopened = stamp(out.statuses_after[0].changed_at.as_ref().unwrap());
    assert!(
        suspended < repriced && repriced < reopened,
        "{suspended} {repriced} {reopened}"
    );
}

#[test]
fn only_partitions_that_changed_need_a_checkpoint() {
    let mut engine = engine();
    kick_off(&mut engine);
    assert!(engine.take_dirty(0), "kick-off changed partition 0");
    assert!(
        !engine.take_dirty(0),
        "nothing changed since the last checkpoint"
    );
    assert!(!engine.take_dirty(1), "partition 1 has no matches");
    step(
        &mut engine,
        &event(4, MatchEventType::Corner, Team::Home, 300, (0, 0)),
    );
    assert!(engine.take_dirty(0));
    engine.handle_status(
        &command(MarketState::Suspended, "trading-console"),
        clock,
        |_, _| {},
    );
    assert!(
        engine.take_dirty(0),
        "a trader command changes the saved state"
    );
}

#[test]
fn idle_matches_are_evicted_and_leave_the_checkpoint() {
    let mut engine = engine();
    kick_off(&mut engine); // last event at clock()
    engine.take_dirty(0);
    let hour = 3_600_000_000_000;
    assert_eq!(engine.evict_idle(clock() + hour, 2 * hour), 0);
    assert_eq!(engine.live_matches(), 1);
    assert_eq!(engine.evict_idle(clock() + 3 * hour, 2 * hour), 1);
    assert_eq!(engine.live_matches(), 0);
    assert!(
        engine.take_dirty(0),
        "the eviction must reach the checkpoint"
    );
    assert!(engine.checkpoint(0, 10, clock()).matches.is_empty());
}

#[test]
fn restored_matches_count_as_seen_at_restore_time() {
    let mut first = engine();
    kick_off(&mut first);
    let checkpoint = first.checkpoint(0, 5, clock());
    let mut second = engine();
    let hour = 3_600_000_000_000;
    second.restore(&checkpoint, clock() + 10 * hour);
    assert_eq!(second.evict_idle(clock() + 11 * hour, 2 * hour), 0);
    assert_eq!(second.evict_idle(clock() + 13 * hour, 2 * hour), 1);
}

#[test]
fn every_transition_also_enters_the_price_stream_in_order() {
    let mut engine = engine();
    assert_eq!(kick_off(&mut engine).sequence, 1);
    let mut before = Vec::new();
    let goal = event(4, MatchEventType::Goal, Team::Home, 600, (1, 0));
    let out = engine.handle_event(&goal, Some(clock() - 500_000), 0, clock, |s, u| {
        before.push((s, u))
    });
    let (suspend, suspend_update) = &before[0];
    assert_eq!(suspend.state, MarketState::Suspended as i32);
    assert_eq!(suspend_update.sequence, 2);
    assert!(suspend_update.prices.is_empty() && !suspend_update.is_snapshot);
    assert_eq!(suspend_update.state_change.as_ref(), Some(suspend));
    assert_eq!(suspend_update.source_event_id, goal.event_id);
    assert!(
        suspend_update.source_event_created_at.is_some(),
        "for event-to-client latency"
    );
    assert_eq!(out.update.as_ref().unwrap().sequence, 3);
    let reopen = &out.state_updates_after[0];
    assert_eq!(reopen.sequence, 4);
    assert_eq!(reopen.state_change.as_ref(), Some(&out.statuses_after[0]));
    assert_eq!(engine.book(MATCH).unwrap().sequence, 4);
}

#[test]
fn prices_before_kick_off_once_both_lineups_are_known() {
    let mut engine = engine();
    let (_, first) = step(&mut engine, &lineup(1, Team::Home, "a"));
    assert!(first.update.is_none(), "one lineup is not enough to price");

    let (_, second) = step(&mut engine, &lineup(2, Team::Away, "b"));
    let snapshot = second.update.expect("pre-match snapshot");
    assert!(snapshot.is_snapshot);
    assert_eq!(snapshot.sequence, 1);
    assert_eq!(snapshot.prices.len(), 3 + 10 + 14 + 2 + 4);
    let props = snapshot
        .prices
        .iter()
        .filter(|p| p.market.as_ref().is_some_and(|m| !m.player_id.is_empty()))
        .count();
    assert_eq!(props, 4, "both player props are priced pre-match");

    let (_, kick) = step(
        &mut engine,
        &event(3, MatchEventType::KickOff, Team::Unspecified, 0, (0, 0)),
    );
    assert!(
        kick.update.is_none(),
        "the kick-off does not move pre-match prices"
    );
}
