//! Settlement scenarios (rule 10, ADR 0012 item 7): one row per case.

use odds_proto::v1::{MarketType, MatchEvent, MatchEventType, Team, VoidReason};

use crate::domain::{MarketRef, MatchState, OpenBet, Outcome, Phase, payout, settle};

const MATCH: &str = "m-1";

fn event(sequence: u64, kind: MatchEventType, team: Team, score: (u32, u32)) -> MatchEvent {
    MatchEvent {
        event_id: format!("e-{sequence}"),
        match_id: MATCH.into(),
        sequence,
        r#type: kind as i32,
        team: team as i32,
        home_score: score.0,
        away_score: score.1,
        ..MatchEvent::default()
    }
}

/// A match with lineups `h-01..h-11` and `a-01..a-11`, kicked off, then `goals` in order
/// (team, scorer), then the given end event.
fn played(goals: &[(Team, &str)], end: MatchEventType) -> MatchState {
    let mut state = MatchState::new(MATCH);
    let mut seq = 0;
    let mut next = || {
        seq += 1;
        seq
    };
    for (team, prefix) in [(Team::Home, "h"), (Team::Away, "a")] {
        let mut lineup = event(next(), MatchEventType::LineupAnnounced, team, (0, 0));
        lineup.lineup_player_ids = (1..=11).map(|n| format!("{prefix}-{n:02}")).collect();
        state.apply_event(&lineup);
    }
    assert_eq!(state.phase, Phase::PreMatch);
    state.apply_event(&event(
        next(),
        MatchEventType::KickOff,
        Team::Unspecified,
        (0, 0),
    ));
    assert_eq!(state.phase, Phase::Live);
    let (mut home, mut away) = (0, 0);
    for (team, scorer) in goals {
        if *team == Team::Home {
            home += 1;
        } else {
            away += 1;
        }
        let mut goal = event(next(), MatchEventType::Goal, *team, (home, away));
        goal.player_id = (*scorer).into();
        state.apply_event(&goal);
    }
    state.apply_event(&event(next(), end, Team::Unspecified, (home, away)));
    state
}

fn bet(market: MarketType, line: f64, player: &str, selection: &str) -> OpenBet {
    OpenBet {
        bet_id: "b-1".into(),
        market: MarketRef::new(market, line, player),
        selection_id: selection.into(),
        stake_minor: 1_000,
        accepted_odds: 2.10,
    }
}

use MarketType::{AsianHandicap, BothTeamsToScore, MatchResult, PlayerToScore, TotalGoals};
use MatchEventType::{Abandoned, FullTime};
use Team::{Away, Home};

#[test]
fn settlement_table() {
    let abandoned = Outcome::Void(VoidReason::MatchAbandoned);
    let rows: Vec<(&str, MatchState, OpenBet, Outcome)> = vec![
        (
            "1X2 home 2-1 wins",
            played(&[(Home, "h-09"), (Away, "a-09"), (Home, "h-10")], FullTime),
            bet(MatchResult, 0.0, "", "HOME"),
            Outcome::Won,
        ),
        (
            "1X2 draw 1-1 loses home",
            played(&[(Home, "h-09"), (Away, "a-09")], FullTime),
            bet(MatchResult, 0.0, "", "HOME"),
            Outcome::Lost,
        ),
        (
            "over 2.5 at 1-1 loses",
            played(&[(Home, "h-09"), (Away, "a-09")], FullTime),
            bet(TotalGoals, 2.5, "", "OVER"),
            Outcome::Lost,
        ),
        (
            "under 2.5 at 1-1 wins",
            played(&[(Home, "h-09"), (Away, "a-09")], FullTime),
            bet(TotalGoals, 2.5, "", "UNDER"),
            Outcome::Won,
        ),
        (
            "handicap -1.0 home at 2-1 pushes",
            played(&[(Home, "h-09"), (Away, "a-09"), (Home, "h-10")], FullTime),
            bet(AsianHandicap, -1.0, "", "HOME"),
            Outcome::Push,
        ),
        (
            "handicap -1.5 home at 2-1 loses",
            played(&[(Home, "h-09"), (Away, "a-09"), (Home, "h-10")], FullTime),
            bet(AsianHandicap, -1.5, "", "HOME"),
            Outcome::Lost,
        ),
        (
            "handicap +0.5 away at 1-1 loses",
            played(&[(Home, "h-09"), (Away, "a-09")], FullTime),
            bet(AsianHandicap, 0.5, "", "AWAY"),
            Outcome::Lost,
        ),
        (
            "both teams to score yes at 1-1 wins",
            played(&[(Home, "h-09"), (Away, "a-09")], FullTime),
            bet(BothTeamsToScore, 0.0, "", "YES"),
            Outcome::Won,
        ),
        (
            "player who never played is void",
            played(&[(Home, "h-09")], FullTime),
            bet(PlayerToScore, 0.0, "h-15", "YES"),
            Outcome::Void(VoidReason::PlayerDidNotPlay),
        ),
        (
            "starter who scored wins",
            played(&[(Home, "h-09")], FullTime),
            bet(PlayerToScore, 0.0, "h-09", "YES"),
            Outcome::Won,
        ),
        (
            "starter who did not score loses yes",
            played(&[(Home, "h-09")], FullTime),
            bet(PlayerToScore, 0.0, "h-10", "YES"),
            Outcome::Lost,
        ),
        (
            "abandoned 1-0: over 0.5 already won",
            played(&[(Home, "h-09")], Abandoned),
            bet(TotalGoals, 0.5, "", "OVER"),
            Outcome::Won,
        ),
        (
            "abandoned 1-0: under 0.5 already lost",
            played(&[(Home, "h-09")], Abandoned),
            bet(TotalGoals, 0.5, "", "UNDER"),
            Outcome::Lost,
        ),
        (
            "abandoned 1-0: over 2.5 undecided is void",
            played(&[(Home, "h-09")], Abandoned),
            bet(TotalGoals, 2.5, "", "OVER"),
            abandoned,
        ),
        (
            "abandoned 1-1: both teams to score yes already won",
            played(&[(Home, "h-09"), (Away, "a-09")], Abandoned),
            bet(BothTeamsToScore, 0.0, "", "YES"),
            Outcome::Won,
        ),
        (
            "abandoned 0-0: 1X2 is void",
            played(&[], Abandoned),
            bet(MatchResult, 0.0, "", "HOME"),
            abandoned,
        ),
        (
            "abandoned 1-0: handicap is void",
            played(&[(Home, "h-09")], Abandoned),
            bet(AsianHandicap, 0.5, "", "HOME"),
            abandoned,
        ),
        (
            "abandoned 1-0: scorer's yes already won",
            played(&[(Home, "h-09")], Abandoned),
            bet(PlayerToScore, 0.0, "h-09", "YES"),
            Outcome::Won,
        ),
        (
            "abandoned 1-0: another player's yes is void",
            played(&[(Home, "h-09")], Abandoned),
            bet(PlayerToScore, 0.0, "h-10", "YES"),
            abandoned,
        ),
    ];
    for (name, state, bet, expected) in rows {
        assert_eq!(settle(&bet, &state), expected, "{name}");
    }
}

#[test]
fn a_substitute_who_came_on_counts_as_played() {
    let mut state = played(&[], MatchEventType::HalfTime);
    let mut sub = event(20, MatchEventType::Substitution, Home, (0, 0));
    sub.player_id = "h-15".into();
    sub.replaced_player_id = "h-02".into();
    state.apply_event(&sub);
    let mut goal = event(21, MatchEventType::Goal, Home, (1, 0));
    goal.player_id = "h-15".into();
    state.apply_event(&goal);
    state.apply_event(&event(22, FullTime, Team::Unspecified, (1, 0)));
    assert_eq!(
        settle(&bet(PlayerToScore, 0.0, "h-15", "YES"), &state),
        Outcome::Won
    );
}

#[test]
fn a_goal_overturned_by_var_does_not_count_for_the_scorer() {
    let mut state = played(&[(Home, "h-09")], MatchEventType::HalfTime);
    let mut review = event(30, MatchEventType::VarReviewEnded, Home, (0, 0));
    review.var_overturned = true;
    state.apply_event(&review);
    state.apply_event(&event(31, FullTime, Team::Unspecified, (0, 0)));
    assert_eq!(
        settle(&bet(PlayerToScore, 0.0, "h-09", "YES"), &state),
        Outcome::Lost
    );
    assert_eq!(
        settle(&bet(MatchResult, 0.0, "", "DRAW"), &state),
        Outcome::Won
    );
}

#[test]
fn a_live_match_leaves_open_markets_undecided() {
    let state = played(&[(Home, "h-09")], MatchEventType::HalfTime);
    assert_eq!(
        settle(&bet(MatchResult, 0.0, "", "HOME"), &state),
        Outcome::Undecided
    );
}

#[test]
fn payout_rounds_down_and_returns_the_stake_on_push_and_void() {
    assert_eq!(payout(Outcome::Won, 1_000, 2.105), 2_105);
    assert_eq!(payout(Outcome::Won, 333, 1.5), 499);
    assert_eq!(payout(Outcome::Lost, 1_000, 2.1), 0);
    assert_eq!(payout(Outcome::Push, 1_000, 2.1), 1_000);
    assert_eq!(
        payout(Outcome::Void(VoidReason::MatchAbandoned), 1_000, 2.1),
        1_000
    );
}
