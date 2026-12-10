"""Statistical checks over 10,000 simulated matches with a fixed seed.

Each check compares a sample mean with its exact expectation using a 99% confidence
interval built from the sample standard deviation (normal approximation, n = 10,000).
"""

import statistics
from collections.abc import Callable
from dataclasses import dataclass
from functools import cache

import pytest

from feed_simulator.domain.events import EventType, MatchEvent, Side
from feed_simulator.domain.intensity import pressure_activity
from feed_simulator.domain.models import MatchRules, Team
from feed_simulator.domain.rng import Rng
from feed_simulator.domain.simulator import MatchSimulator
from tests.conftest import make_team

pytestmark = pytest.mark.slow

N_MATCHES = 10_000
Z_99 = statistics.NormalDist().inv_cdf(0.995)

DEFAULT = MatchRules()
STRONG_EFFECTS = MatchRules(
    pressure_starts_per_90=8.0,
    pressure_multiplier=2.5,
    red_cards_per_90=0.6,
    red_card_own_multiplier=0.5,
    red_card_opponent_multiplier=1.5,
)
NEUTRAL = MatchRules(
    pressure_multiplier=1.0,
    red_card_own_multiplier=1.0,
    red_card_opponent_multiplier=1.0,
    var_review_probability=0.0,
)
RULE_SETS = {"default": DEFAULT, "strong-effects": STRONG_EFFECTS, "neutral": NEUTRAL}
FIXTURES = {
    "favourite-at-home": (make_team("strong", 1.35, 0.75), make_team("weak", 0.75, 1.25)),
    "balanced": (make_team("mid-a", 1.0, 1.0), make_team("mid-b", 1.0, 1.0)),
    "underdog-at-home": (make_team("weak", 0.75, 1.25), make_team("strong", 1.35, 0.75)),
}


@dataclass(frozen=True)
class Sample:
    rules: MatchRules
    home: Team
    away: Team
    completed: tuple[tuple[MatchEvent, ...], ...]
    abandoned: int


@cache
def sample(rules_name: str, fixture_name: str) -> Sample:
    rules = RULE_SETS[rules_name]
    home, away = FIXTURES[fixture_name]
    completed: list[tuple[MatchEvent, ...]] = []
    abandoned = 0
    for i in range(N_MATCHES):
        events = MatchSimulator(
            f"{fixture_name}-{i}", home, away, rules, Rng(f"stat:{rules_name}:{fixture_name}:{i}")
        ).run()
        if events[-1].type is EventType.FULL_TIME:
            completed.append(tuple(events))
        else:
            abandoned += 1
    return Sample(rules, home, away, tuple(completed), abandoned)


def assert_mean_within_ci(values: list[float], expected: float, label: str) -> None:
    mean = statistics.fmean(values)
    half_width = Z_99 * statistics.stdev(values) / len(values) ** 0.5
    assert (
        abs(mean - expected) <= half_width
    ), f"{label}: mean {mean:.4f} outside {expected:.4f} ± {half_width:.4f} (99% CI)"


def per_match(s: Sample, value: Callable[[tuple[MatchEvent, ...]], float]) -> list[float]:
    return [value(events) for events in s.completed]


@pytest.mark.parametrize("fixture_name", sorted(FIXTURES))
@pytest.mark.parametrize("rules_name", sorted(RULE_SETS))
def test_mean_goals_match_configured_rate(rules_name: str, fixture_name: str) -> None:
    s = sample(rules_name, fixture_name)
    final = [events[-1] for events in s.completed]
    for side, goals in ((Side.HOME, [e.home_score for e in final]),
                        (Side.AWAY, [e.away_score for e in final])):  # fmt: skip
        expected = s.rules.expected_goals(s.home, s.away, side) * s.rules.minutes / 90
        assert_mean_within_ci(goals, expected, f"{rules_name}/{fixture_name}/{side}")


def test_red_cards_match_configured_rate() -> None:
    s = sample("strong-effects", "balanced")
    reds = per_match(s, lambda ev: sum(e.type is EventType.RED_CARD and e.side is Side.HOME
                                       for e in ev))  # fmt: skip
    assert_mean_within_ci(reds, s.rules.red_cards_per_90 * s.rules.minutes / 90, "red cards")


def test_corners_match_pressure_model() -> None:
    """Corners scale with pressure only, so their mean checks the pressure-activity DP."""
    s = sample("strong-effects", "balanced")
    expected = sum(
        s.rules.corners_per_90 / 90 * (1 + q * (s.rules.pressure_multiplier - 1))
        for q in pressure_activity(s.rules)
    )
    corners = per_match(s, lambda ev: sum(e.type is EventType.CORNER and e.side is Side.HOME
                                          for e in ev))  # fmt: skip
    assert_mean_within_ci(corners, expected, "corners")


def test_pressure_raises_scoring_rate() -> None:
    """Goals per minute under pressure are clearly higher than without pressure."""
    s = sample("strong-effects", "balanced")
    goals = {True: 0, False: 0}
    minutes = {True: 0, False: 0}
    for events in s.completed:
        active_since: int | None = None
        last_clock = 0
        for event in events:
            if event.side is not Side.HOME:
                continue
            if event.type is EventType.PRESSURE_STARTED:
                minutes[False] += (event.clock_seconds - last_clock) // 60
                active_since = event.clock_seconds
            elif event.type is EventType.PRESSURE_ENDED and active_since is not None:
                minutes[True] += (event.clock_seconds + 1 - active_since) // 60
                last_clock = event.clock_seconds + 1
                active_since = None
            elif event.type is EventType.GOAL:
                goals[active_since is not None] += 1
        minutes[False] += (s.rules.minutes * 60 - last_clock) // 60
    rate_on = goals[True] / minutes[True]
    rate_off = goals[False] / minutes[False]
    assert rate_on / rate_off > 0.75 * s.rules.pressure_multiplier


def test_abandonment_rate() -> None:
    s = sample("default", "balanced")
    flags = [1.0] * s.abandoned + [0.0] * len(s.completed)
    assert_mean_within_ci(flags, s.rules.abandonment_probability, "abandonment")
