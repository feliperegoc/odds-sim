use odds_proto::v1::{MatchEvent, MatchEventType, Team};

use super::*;

const MATCH: &str = "m-1";

fn event(sequence: u64, kind: MatchEventType, clock: u32, score: (u32, u32)) -> MatchEvent {
    MatchEvent {
        event_id: format!("{MATCH}-{sequence}"),
        match_id: MATCH.into(),
        sequence,
        r#type: kind as i32,
        team: Team::Home as i32,
        match_clock_seconds: clock,
        home_score: score.0,
        away_score: score.1,
        home_team_id: "lagoa-funda".into(),
        away_team_id: "estrela-polar".into(),
        ..MatchEvent::default()
    }
}

#[test]
fn events_build_the_fixture_with_teams_score_and_clock() {
    let mut book = FixtureBook::default();
    book.apply(&event(1, MatchEventType::LineupAnnounced, 0, (0, 0)), 10);
    assert_eq!(book.get(MATCH).unwrap().status, FixtureStatus::Scheduled);
    book.apply(&event(2, MatchEventType::KickOff, 0, (0, 0)), 11);
    book.apply(&event(3, MatchEventType::Goal, 754, (1, 0)), 12);
    let f = book.get(MATCH).unwrap();
    assert_eq!(f.status, FixtureStatus::Live);
    assert_eq!(
        (f.home_team_id.as_str(), f.away_team_id.as_str()),
        ("lagoa-funda", "estrela-polar")
    );
    assert_eq!((f.home_score, f.away_score, f.clock_seconds), (1, 0, 754));
}

#[test]
fn replayed_or_old_events_change_nothing() {
    let mut book = FixtureBook::default();
    book.apply(&event(2, MatchEventType::KickOff, 0, (0, 0)), 1);
    book.apply(&event(5, MatchEventType::Goal, 900, (1, 0)), 2);
    assert!(!book.apply(&event(4, MatchEventType::Corner, 600, (0, 0)), 3));
    assert!(!book.apply(&event(5, MatchEventType::Goal, 900, (1, 0)), 4));
    let f = book.get(MATCH).unwrap();
    assert_eq!(
        (f.home_score, f.clock_seconds, f.last_sequence),
        (1, 900, 5)
    );
}

#[test]
fn full_time_finishes_and_abandonment_abandons() {
    let mut book = FixtureBook::default();
    book.apply(&event(2, MatchEventType::KickOff, 0, (0, 0)), 1);
    book.apply(&event(9, MatchEventType::FullTime, 5_400, (2, 1)), 2);
    assert_eq!(book.get(MATCH).unwrap().status, FixtureStatus::Finished);
    let mut other = MatchEvent {
        match_id: "m-2".into(),
        ..event(3, MatchEventType::Abandoned, 2_000, (0, 0))
    };
    other.event_id = "m-2-3".into();
    book.apply(&other, 3);
    assert_eq!(book.get("m-2").unwrap().status, FixtureStatus::Abandoned);
}

#[test]
fn a_match_first_seen_mid_way_is_live() {
    let mut book = FixtureBook::default();
    book.apply(&event(17, MatchEventType::Corner, 1_200, (0, 1)), 1);
    assert_eq!(book.get(MATCH).unwrap().status, FixtureStatus::Live);
}

#[test]
fn listing_is_sorted_and_filters_by_status() {
    let mut book = FixtureBook::default();
    for (id, kind) in [
        ("b", MatchEventType::KickOff),
        ("a", MatchEventType::KickOff),
        ("c", MatchEventType::LineupAnnounced),
    ] {
        let mut e = event(1, kind, 0, (0, 0));
        e.match_id = id.into();
        book.apply(&e, 1);
    }
    let all: Vec<_> = book.list(None).iter().map(|f| f.match_id.clone()).collect();
    assert_eq!(all, ["a", "b", "c"]);
    let live: Vec<_> = book
        .list(Some(FixtureStatus::Live))
        .iter()
        .map(|f| f.match_id.clone())
        .collect();
    assert_eq!(live, ["a", "b"]);
}

#[test]
fn idle_fixtures_are_evicted() {
    let mut book = FixtureBook::default();
    book.apply(&event(2, MatchEventType::KickOff, 0, (0, 0)), 100);
    assert_eq!(book.evict_idle(150, 100), 0);
    assert_eq!(book.evict_idle(201, 100), 1);
    assert!(book.get(MATCH).is_none());
}
