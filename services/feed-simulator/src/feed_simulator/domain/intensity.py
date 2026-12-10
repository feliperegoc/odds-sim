"""Per-minute event probabilities that keep configured goal rates exact on average.

Pressure spells and red cards change a team's scoring rate during a match. To keep the
*average* number of goals equal to the configured rate (what the statistical tests
check), each minute's rate is divided by the exact expectation of those multipliers at
that minute. The effects still apply match by match: a team under pressure scores more,
a team with a red card scores less, but the long-run mean is unchanged.

Model, per team and per minute t = 1..minutes:
  * pressure starts with probability p_s = pressure_starts_per_90 / 90 when inactive and
    stays active for D minutes (including the starting minute);
  * a red card happens with probability p_r = red_cards_per_90 / 90;
  * multiplier M_t = m^[pressure active] * a^R_own * b^R_opp, with R the reds shown
    before minute t, a = red_card_own_multiplier and b = red_card_opponent_multiplier.
Pressure and the two red-card counts are independent, so
  E[M_t] = (1 + q_t (m - 1)) * (1 - p_r + p_r a)^(t-1) * (1 - p_r + p_r b)^(t-1),
where q_t = P(pressure active in minute t) comes from a small dynamic program.
"""

from functools import lru_cache

from feed_simulator.domain.models import MatchRules


def pressure_activity(rules: MatchRules) -> tuple[float, ...]:
    """q_t for t = 1..minutes: probability that pressure is active during minute t."""
    return _pressure_activity(
        rules.minutes, rules.pressure_starts_per_90 / 90, rules.pressure_duration_minutes
    )


@lru_cache(maxsize=64)
def _pressure_activity(minutes: int, start_probability: float, duration: int) -> tuple[float, ...]:
    # remaining[r] = probability that r active minutes remain at the start of a minute.
    remaining = [0.0] * (duration + 1)
    remaining[0] = 1.0
    activity: list[float] = []
    for _ in range(minutes):
        after_decision = remaining[:]
        started = remaining[0] * start_probability
        after_decision[0] -= started
        after_decision[duration] += started
        activity.append(1.0 - after_decision[0])
        remaining = [0.0] * (duration + 1)
        remaining[0] = after_decision[0] + after_decision[1]
        for r in range(2, duration + 1):
            remaining[r - 1] += after_decision[r]
    return tuple(activity)


def expected_multipliers(rules: MatchRules) -> tuple[float, ...]:
    """E[M_t] for t = 1..minutes (identical for both teams)."""
    return _expected_multipliers(rules)


@lru_cache(maxsize=64)
def _expected_multipliers(rules: MatchRules) -> tuple[float, ...]:
    p_red = rules.red_cards_per_90 / 90
    own = 1 - p_red + p_red * rules.red_card_own_multiplier
    opponent = 1 - p_red + p_red * rules.red_card_opponent_multiplier
    activity = pressure_activity(rules)
    return tuple(
        (1 + q * (rules.pressure_multiplier - 1)) * (own * opponent) ** (minute - 1)
        for minute, q in enumerate(activity, start=1)
    )


def state_multiplier(
    rules: MatchRules, *, under_pressure: bool, own_reds: int, opponent_reds: int
) -> float:
    """M_t for the current state of one team."""
    pressure = rules.pressure_multiplier if under_pressure else 1.0
    return (
        pressure
        * rules.red_card_own_multiplier**own_reds
        * rules.red_card_opponent_multiplier**opponent_reds
    )
