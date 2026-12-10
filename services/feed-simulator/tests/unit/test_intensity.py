"""Exact expectations used to keep goal rates calibrated."""

import pytest

from feed_simulator.domain.intensity import (
    expected_multipliers,
    pressure_activity,
    state_multiplier,
)
from feed_simulator.domain.models import MatchRules


def test_pressure_never_starts() -> None:
    assert set(pressure_activity(MatchRules(pressure_starts_per_90=0))) == {0.0}


def test_one_minute_spells_are_active_with_start_probability() -> None:
    rules = MatchRules(pressure_starts_per_90=9.0, pressure_duration_minutes=1)
    assert pressure_activity(rules) == pytest.approx([0.1] * rules.minutes)


def test_pressure_that_always_starts_is_always_active() -> None:
    rules = MatchRules(pressure_starts_per_90=89.99, pressure_duration_minutes=3)
    activity = pressure_activity(rules)
    assert activity[0] == pytest.approx(89.99 / 90)
    assert all(0 <= q <= 1 for q in activity)


def test_activity_matches_hand_computed_two_minute_spells() -> None:
    # p = 0.5, D = 2: minute 1 active w.p. 0.5; minute 2 active if started in minute 1
    # (0.5) or started fresh in minute 2 (0.5 * 0.5) -> 0.75.
    rules = MatchRules(pressure_starts_per_90=45.0, pressure_duration_minutes=2)
    assert pressure_activity(rules)[:2] == pytest.approx([0.5, 0.75])


def test_neutral_effects_give_unit_multipliers() -> None:
    rules = MatchRules(
        pressure_multiplier=1.0, red_card_own_multiplier=1.0, red_card_opponent_multiplier=1.0
    )
    assert expected_multipliers(rules) == pytest.approx([1.0] * rules.minutes)
    assert state_multiplier(rules, under_pressure=True, own_reds=2, opponent_reds=1) == 1.0


def test_first_minute_has_no_red_card_effect() -> None:
    rules = MatchRules()
    q1 = pressure_activity(rules)[0]
    assert expected_multipliers(rules)[0] == pytest.approx(1 + q1 * (rules.pressure_multiplier - 1))


def test_state_multiplier_combines_effects() -> None:
    rules = MatchRules(
        pressure_multiplier=1.5, red_card_own_multiplier=0.8, red_card_opponent_multiplier=1.1
    )
    value = state_multiplier(rules, under_pressure=True, own_reds=1, opponent_reds=2)
    assert value == pytest.approx(1.5 * 0.8 * 1.1**2)
