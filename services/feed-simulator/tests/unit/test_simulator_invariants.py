"""Structural invariants every simulated match must satisfy."""

from collections import Counter

import pytest
from hypothesis import given, settings
from hypothesis import strategies as st

from feed_simulator.domain.events import EventType, MatchEvent, Side
from feed_simulator.domain.models import MatchRules, Team
from feed_simulator.domain.rng import Rng
from feed_simulator.domain.simulator import MatchSimulator


def simulate(home: Team, away: Team, rules: MatchRules, seed: str) -> list[MatchEvent]:
    return MatchSimulator(f"match-{seed}", home, away, rules, Rng(seed)).run()


# A busy configuration makes rare paths (reds, penalties, VAR) show up often.
BUSY_RULES = MatchRules(
    penalties_per_90=1.5,
    var_review_probability=0.8,
    var_overturn_probability=0.5,
    red_cards_per_90=1.5,
    yellow_cards_per_90=6.0,
    abandonment_probability=0.05,
)

seeds = st.text(min_size=1, max_size=12)
rule_sets = st.sampled_from(
    [MatchRules(), BUSY_RULES, MatchRules(minutes=20, substitution_window=(11, 19))]
)


@settings(max_examples=150, deadline=None)
@given(seed=seeds, rules=rule_sets)
def test_match_invariants(home: Team, away: Team, seed: str, rules: MatchRules) -> None:
    events = simulate(home, away, rules, seed)
    types = [e.type for e in events]

    # Ordering: lineups, kick-off first; exactly one terminal event, last.
    assert types[:3] == [EventType.LINEUP_ANNOUNCED, EventType.LINEUP_ANNOUNCED, EventType.KICK_OFF]
    assert types[-1] in {EventType.FULL_TIME, EventType.ABANDONED}
    assert sum(t in {EventType.FULL_TIME, EventType.ABANDONED} for t in types) == 1

    # Every event names both teams.
    assert {(e.home_team_id, e.away_team_id) for e in events} == {(home.id, away.id)}

    # Sequence 1..n without gaps, unique ids, non-decreasing clock inside the match.
    assert [e.sequence for e in events] == list(range(1, len(events) + 1))
    assert len({e.event_id for e in events}) == len(events)
    clocks = [e.clock_seconds for e in events]
    assert clocks == sorted(clocks)
    assert clocks[-1] <= rules.minutes * 60

    # Score: replaying goals and VAR overturns reproduces every reported score.
    score = {Side.HOME: 0, Side.AWAY: 0}
    for event in events:
        if event.type is EventType.GOAL:
            assert event.side is not None
            score[event.side] += 1
        if event.type is EventType.VAR_REVIEW_ENDED and event.var_overturned:
            assert event.side is not None
            score[event.side] -= 1
        assert (event.home_score, event.away_score) == (score[Side.HOME], score[Side.AWAY])
        assert event.home_score >= 0 and event.away_score >= 0

    # Every pressure spell that starts also ends.
    for side in Side:
        started = sum(e.type is EventType.PRESSURE_STARTED and e.side is side for e in events)
        ended = sum(e.type is EventType.PRESSURE_ENDED and e.side is side for e in events)
        assert started == ended, f"{side}: {started} pressure spells started, {ended} ended"

    # Half time comes once, at the right clock, when the match reaches it.
    if types[-1] is EventType.FULL_TIME:
        half = [e for e in events if e.type is EventType.HALF_TIME]
        assert len(half) == 1 and half[0].clock_seconds == rules.half_minutes * 60


@settings(max_examples=150, deadline=None)
@given(seed=seeds)
def test_players_are_consistent(home: Team, away: Team, seed: str) -> None:
    events = simulate(home, away, BUSY_RULES, seed)
    on_pitch: dict[Side, set[str]] = {}
    bench: dict[Side, set[str]] = {}
    sides = {Side.HOME: home, Side.AWAY: away}
    substitutions: Counter[Side] = Counter()

    for event in events:
        side = event.side
        if event.type is EventType.LINEUP_ANNOUNCED:
            assert side is not None and len(event.lineup_player_ids) == 11
            on_pitch[side] = set(event.lineup_player_ids)
            bench[side] = {p.id for p in sides[side].players} - on_pitch[side]
        elif event.type in {EventType.GOAL, EventType.YELLOW_CARD, EventType.PENALTY_MISSED}:
            assert side is not None
            assert event.player_id in on_pitch[side], f"{event.type} by player not on pitch"
        elif event.type is EventType.RED_CARD:
            assert side is not None and event.player_id in on_pitch[side]
            on_pitch[side].remove(event.player_id)
        elif event.type is EventType.SUBSTITUTION:
            assert side is not None
            assert event.replaced_player_id in on_pitch[side]
            assert event.player_id in bench[side]
            on_pitch[side].remove(event.replaced_player_id)
            bench[side].remove(event.player_id)
            on_pitch[side].add(event.player_id)
            substitutions[side] += 1

    for side in Side:
        assert substitutions[side] <= BUSY_RULES.max_substitutions


@pytest.mark.parametrize("seed", ["a", "b", "c"])
def test_same_seed_same_match(home: Team, away: Team, rules: MatchRules, seed: str) -> None:
    assert simulate(home, away, rules, seed) == simulate(home, away, rules, seed)


def test_different_seeds_differ(home: Team, away: Team, rules: MatchRules) -> None:
    assert simulate(home, away, rules, "x") != simulate(home, away, rules, "y")


@settings(max_examples=200, deadline=None)
@given(seed=seeds)
def test_follow_ups_resolve_within_the_same_half(home: Team, away: Team, seed: str) -> None:
    """Every penalty is taken and every VAR review ends before its half is over."""
    events = simulate(home, away, BUSY_RULES, seed)
    if events[-1].type is not EventType.FULL_TIME:
        return
    half_time = next(i for i, e in enumerate(events) if e.type is EventType.HALF_TIME)
    for half in (events[:half_time], events[half_time:]):
        for side in Side:
            awarded = sum(e.type is EventType.PENALTY_AWARDED and e.side is side for e in half)
            started = sum(e.type is EventType.VAR_REVIEW_STARTED and e.side is side for e in half)
            ended = sum(e.type is EventType.VAR_REVIEW_ENDED and e.side is side for e in half)
            assert started == ended
            # A penalty resolves as PENALTY_MISSED or as a GOAL right after being awarded.
            resolved = 0
            for i, event in enumerate(half):
                if event.type is EventType.PENALTY_AWARDED and event.side is side:
                    later = [e for e in half[i + 1 :] if e.side is side]
                    assert any(
                        e.type in {EventType.GOAL, EventType.PENALTY_MISSED} for e in later
                    ), "penalty never taken"
                    resolved += 1
            assert resolved == awarded
