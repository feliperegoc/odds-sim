//! Engine rules without Kafka: snapshots, deltas, suspension, withdrawals, numbering.

use odds_proto::v1::{
    MarketState, MarketStatus, MatchEvent, MatchEventType, ModelParameters, PairRates,
    PlayerScoringShare, PriceUpdate, Team,
};
use pricing_core::PricingConfig;
use pricing_engine::engine::Engine;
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

fn kick_off(engine: &mut Engine) -> PriceUpdate {
    engine.handle_event(&lineup(1, Team::Home, "a"), None, clock);
    engine.handle_event(&lineup(2, Team::Away, "b"), None, clock);
    engine
        .handle_event(
            &event(3, MatchEventType::KickOff, Team::Unspecified, 0, (0, 0)),
            Some(clock() - 500_000),
            clock,
        )
        .update
        .expect("kick-off publishes a snapshot")
}

#[test]
fn kick_off_publishes_a_numbered_snapshot_of_every_market() {
    let mut engine = engine();
    let snapshot = kick_off(&mut engine);
    assert!(snapshot.is_snapshot);
    assert_eq!(snapshot.sequence, 1);
    // 1X2 (3) + 5 totals (2) + 7 handicaps (2) + both teams (2) + 2 player props (2)
    assert_eq!(snapshot.prices.len(), 3 + 10 + 14 + 2 + 4);
    assert!(
        snapshot
            .prices
            .iter()
            .all(|p| !p.withdrawn && p.odds >= 1.01)
    );
    let created = snapshot.source_event_created_at.unwrap();
    assert_eq!(
        i64::from(created.nanos) + created.seconds * 1_000_000_000,
        clock() - 500_000
    );
    assert!(
        snapshot
            .prices
            .iter()
            .any(|p| p.market.as_ref().unwrap().player_id == "a-09")
    );
}

#[test]
fn a_goal_publishes_a_delta_with_the_next_sequence() {
    let mut engine = engine();
    kick_off(&mut engine);
    let update = engine
        .handle_event(
            &event(4, MatchEventType::Goal, Team::Home, 600, (1, 0)),
            None,
            clock,
        )
        .update
        .unwrap();
    assert!(!update.is_snapshot);
    assert_eq!(update.sequence, 2);
    let home_win = update
        .prices
        .iter()
        .find(|p| {
            p.market.as_ref().unwrap().market_type == odds_proto::v1::MarketType::MatchResult as i32
                && p.selection_id == "HOME"
        })
        .unwrap();
    assert!(
        home_win.odds < 2.0,
        "home odds should shorten after the goal: {}",
        home_win.odds
    );
}

#[test]
fn an_unchanged_state_publishes_nothing_and_keeps_numbering() {
    let mut engine = engine();
    kick_off(&mut engine);
    let same = engine.handle_event(
        &event(4, MatchEventType::Corner, Team::Home, 0, (0, 0)),
        None,
        clock,
    );
    assert!(same.update.is_none());
    let next = engine
        .handle_event(
            &event(5, MatchEventType::Goal, Team::Away, 120, (0, 1)),
            None,
            clock,
        )
        .update
        .unwrap();
    assert_eq!(
        next.sequence, 2,
        "no gap after an update with nothing to publish"
    );
}

#[test]
fn nothing_is_published_while_suspended_and_reopening_sends_a_snapshot() {
    let mut engine = engine();
    kick_off(&mut engine);
    let suspend = MarketStatus {
        match_id: MATCH.into(),
        state: MarketState::Suspended as i32,
        ..Default::default()
    };
    assert!(engine.handle_status(&suspend, clock).update.is_none());
    for (n, clock_s) in [(4, 900u32), (5, 960), (6, 1_020)] {
        let held = engine.handle_event(
            &event(
                n,
                MatchEventType::Goal,
                Team::Home,
                clock_s,
                (n as u32 - 3, 0),
            ),
            None,
            clock,
        );
        assert!(held.update.is_none(), "published while suspended");
    }
    assert_eq!(engine.counters.held_while_suspended, 3);
    let reopen = MarketStatus {
        match_id: MATCH.into(),
        state: MarketState::Open as i32,
        ..Default::default()
    };
    let snapshot = engine.handle_status(&reopen, clock).update.unwrap();
    assert!(snapshot.is_snapshot);
    assert_eq!(snapshot.sequence, 2);
}

#[test]
fn a_player_sent_off_has_his_prop_withdrawn() {
    let mut engine = engine();
    kick_off(&mut engine);
    let mut red = event(4, MatchEventType::RedCard, Team::Home, 1_200, (0, 0));
    red.player_id = "a-09".into();
    let update = engine.handle_event(&red, None, clock).update.unwrap();
    let prop: Vec<_> = update
        .prices
        .iter()
        .filter(|p| p.market.as_ref().unwrap().player_id == "a-09")
        .collect();
    assert!(prop.iter().any(|p| p.selection_id == "YES" && p.withdrawn));
}

#[test]
fn parameters_of_another_model_are_ignored_and_no_rates_means_no_prices() {
    let mut engine = Engine::new(PricingConfig::default(), 0.001, 90.0, "odds-score-model");
    assert!(!engine.handle_parameters(&params("someone-else")));
    engine.handle_event(&lineup(1, Team::Home, "a"), None, clock);
    let out = engine.handle_event(
        &event(2, MatchEventType::KickOff, Team::Unspecified, 0, (0, 0)),
        None,
        clock,
    );
    assert!(out.update.is_none());
    assert_eq!(engine.counters.without_rates, 1);
}

#[test]
fn full_time_forgets_the_match() {
    let mut engine = engine();
    kick_off(&mut engine);
    assert_eq!(engine.live_matches(), 1);
    engine.handle_event(
        &event(
            4,
            MatchEventType::FullTime,
            Team::Unspecified,
            5_400,
            (0, 0),
        ),
        None,
        clock,
    );
    assert_eq!(engine.live_matches(), 0);
}

#[derive(Debug, Clone)]
enum Step {
    Event(MatchEventType, bool),
    Suspend,
    Reopen,
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let kinds = prop_oneof![
        Just(MatchEventType::Goal),
        Just(MatchEventType::Corner),
        Just(MatchEventType::YellowCard),
        Just(MatchEventType::RedCard),
        Just(MatchEventType::PressureStarted),
    ];
    prop::collection::vec(
        prop_oneof![
            6 => (kinds, any::<bool>()).prop_map(|(k, home)| Step::Event(k, home)),
            1 => Just(Step::Suspend),
            1 => Just(Step::Reopen),
        ],
        1..120,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn numbering_has_no_gaps_and_suspension_is_respected(plan in steps()) {
        let mut engine = engine();
        let mut last = kick_off(&mut engine).sequence;
        let mut suspended = false;
        let mut score = (0u32, 0u32);
        for (n, step) in plan.into_iter().enumerate() {
            let clock_s = 60 * (n as u32 + 1);
            let out = match step {
                Step::Event(kind, home) => {
                    if kind == MatchEventType::Goal {
                        if home { score.0 += 1 } else { score.1 += 1 }
                    }
                    let team = if home { Team::Home } else { Team::Away };
                    engine.handle_event(&event(n as u64 + 10, kind, team, clock_s.min(5_399), score), None, clock)
                }
                Step::Suspend => {
                    suspended = true;
                    engine.handle_status(&MarketStatus { match_id: MATCH.into(),
                        state: MarketState::Suspended as i32, ..Default::default() }, clock)
                }
                Step::Reopen => {
                    let was = suspended;
                    suspended = false;
                    let out = engine.handle_status(&MarketStatus { match_id: MATCH.into(),
                        state: MarketState::Open as i32, ..Default::default() }, clock);
                    if was { prop_assert!(out.update.as_ref().is_some_and(|u| u.is_snapshot)); }
                    out
                }
            };
            if let Some(update) = out.update {
                prop_assert!(!suspended, "published while suspended");
                prop_assert_eq!(update.sequence, last + 1);
                last = update.sequence;
            }
        }
    }
}
