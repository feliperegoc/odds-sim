use odds_proto::Timestamp;
use odds_proto::v1::{MarketState, MarketStatus, MatchEvent, MatchEventType, Team};

use super::Book;
use crate::domain::Phase;

fn at(seconds: i64) -> Option<Timestamp> {
    Some(Timestamp { seconds, nanos: 0 })
}

fn event(sequence: u64, kind: MatchEventType, seconds: i64, score: (u32, u32)) -> MatchEvent {
    MatchEvent {
        match_id: "00000000-0000-0000-0000-000000000001".into(),
        sequence,
        r#type: kind as i32,
        team: Team::Home as i32,
        home_score: score.0,
        away_score: score.1,
        home_team_id: "porto-azul".into(),
        away_team_id: "vila-nova".into(),
        occurred_at: at(seconds),
        ..MatchEvent::default()
    }
}

#[test]
fn rows_are_written_on_first_sight_kick_off_goals_and_the_end() {
    let mut book = Book::default();
    let first = book.on_event(&event(1, MatchEventType::LineupAnnounced, 100, (0, 0)));
    let row = first.expect("first sight creates the row");
    assert_eq!((row.status, row.kickoff_at_s), ("SCHEDULED", 100.0));
    assert_eq!(
        (row.home_team.as_str(), row.away_team.as_str()),
        ("porto-azul", "vila-nova")
    );
    assert!(
        book.on_event(&event(2, MatchEventType::LineupAnnounced, 100, (0, 0)))
            .is_none()
    );

    let kick = book
        .on_event(&event(3, MatchEventType::KickOff, 160, (0, 0)))
        .unwrap();
    assert_eq!((kick.status, kick.kickoff_at_s), ("LIVE", 160.0));
    assert!(
        book.on_event(&event(4, MatchEventType::Corner, 170, (0, 0)))
            .is_none()
    );
    let goal = book
        .on_event(&event(5, MatchEventType::Goal, 200, (1, 0)))
        .unwrap();
    assert_eq!((goal.home_score, goal.kickoff_at_s), (1, 160.0));
    let end = book
        .on_event(&event(6, MatchEventType::FullTime, 300, (1, 0)))
        .unwrap();
    assert_eq!(end.status, "FINISHED");
    assert_eq!(
        book.view("00000000-0000-0000-0000-000000000001")
            .unwrap()
            .phase,
        Phase::Finished
    );
}

#[test]
fn an_event_seen_twice_is_applied_once() {
    let mut book = Book::default();
    let mut goal = event(5, MatchEventType::Goal, 200, (1, 0));
    goal.player_id = "h-09".into();
    book.on_event(&event(1, MatchEventType::KickOff, 100, (0, 0)));
    book.on_event(&goal);
    assert!(book.on_event(&goal).is_none());
    let tracked = book.get("00000000-0000-0000-0000-000000000001").unwrap();
    assert_eq!(tracked.state.goals_of("h-09"), 1);
}

#[test]
fn commands_enter_the_timeline_at_their_time() {
    let mut book = Book::default();
    book.on_event(&event(1, MatchEventType::KickOff, 100, (0, 0)));
    book.on_status(&MarketStatus {
        match_id: "00000000-0000-0000-0000-000000000001".into(),
        state: MarketState::Suspended as i32,
        changed_at: at(150),
        ..MarketStatus::default()
    });
    let tracked = book.get("00000000-0000-0000-0000-000000000001").unwrap();
    assert_eq!(
        tracked.timeline.state_at(149_000_000_000),
        MarketState::Open
    );
    assert_eq!(
        tracked.timeline.state_at(150_000_000_000),
        MarketState::Suspended
    );
}

#[test]
fn finished_matches_are_forgotten_after_the_retention() {
    let mut book = Book::default();
    book.on_event(&event(1, MatchEventType::KickOff, 100, (0, 0)));
    book.on_event(&event(2, MatchEventType::FullTime, 200, (0, 0)));
    let mut live = event(1, MatchEventType::KickOff, 100, (0, 0));
    live.match_id = "00000000-0000-0000-0000-000000000002".into();
    book.on_event(&live);

    assert_eq!(
        book.evict(200_000_000_000 + 599_000_000_000, 600_000_000_000),
        0
    );
    assert_eq!(
        book.evict(200_000_000_000 + 600_000_000_000, 600_000_000_000),
        1
    );
    assert!(book.get("00000000-0000-0000-0000-000000000001").is_none());
    assert!(
        book.get("00000000-0000-0000-0000-000000000002").is_some(),
        "live matches stay"
    );
}
