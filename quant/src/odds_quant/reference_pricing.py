"""Reference pricing for every market of business rules 1-4.

This module is the source of truth for the parity tests of the Rust engine (phase 4):
readable, deterministic, double precision, no I/O.

Model (rule 2)
--------------
Goals of each side follow a Poisson law. Pre-match rates come from the Dixon-Coles model
(``quant.dixon_coles``), which also corrects the four low scores 0-0, 1-0, 0-1 and 1-1 with
the factor tau(x, y; lambda, mu, rho). In play, only the *remaining* goals are random:
their rates are the pre-match rates scaled by the fraction of time left and adjusted by
score and red cards; the final score is the current score plus the remaining goals.

Margin (rule 3)
---------------
Fair probabilities p_i become implied probabilities q_i with sum(q) = 1 + margin:

* proportional: q_i = p_i * (1 + m)
* power:        q_i = p_i ** k, with k < 1 solved so the sum is 1 + m
* Shin:         q_i = S * sqrt(z p_i + (1 - z) p_i**2), S = sum_j sqrt(z p_j + (1 - z) p_j**2),
                with z solved so the sum, S**2, is 1 + m (Shin, 1993). The largest margin
                Shin can carry is (sum sqrt(p_i))**2 - 1; beyond it, proportional is used.

Odds are 1 / q_i, never below ``min_odds``, and a selection whose fair probability is under
``min_probability`` is not published (rule 4).
"""

from collections.abc import Sequence
from dataclasses import dataclass, field
from enum import StrEnum
from math import exp, isclose, sqrt

import numpy as np
from numpy.typing import NDArray
from scipy.optimize import brentq
from scipy.stats import poisson

DEFAULT_MAX_GOALS = 12
TOTAL_LINES: tuple[float, ...] = (0.5, 1.5, 2.5, 3.5, 4.5)
HANDICAP_LINES: tuple[float, ...] = (-1.5, -1.0, -0.5, 0.0, 0.5, 1.0, 1.5)
_SOLVER_TOLERANCE = 1e-14


class MarketType(StrEnum):
    """Same names as `oddsim.v1.MarketType` without the prefix."""

    MATCH_RESULT = "MATCH_RESULT"
    TOTAL_GOALS = "TOTAL_GOALS"
    ASIAN_HANDICAP = "ASIAN_HANDICAP"
    BOTH_TEAMS_TO_SCORE = "BOTH_TEAMS_TO_SCORE"
    PLAYER_TO_SCORE = "PLAYER_TO_SCORE"


class MarginMethod(StrEnum):
    PROPORTIONAL = "PROPORTIONAL"
    POWER = "POWER"
    SHIN = "SHIN"


# ---------------------------------------------------------------------------- inputs


@dataclass(frozen=True, slots=True)
class MatchRates:
    """Pre-match expected goals per full match and the Dixon-Coles low-score correction."""

    home: float
    away: float
    rho: float = 0.0

    def __post_init__(self) -> None:
        if self.home < 0 or self.away < 0:
            raise ValueError("rates must be non-negative")
        check_rho(self.home, self.away, self.rho)


@dataclass(frozen=True, slots=True)
class MatchState:
    """What has happened so far. A pre-match state is the default."""

    minute: float = 0.0
    duration: float = 90.0
    home_goals: int = 0
    away_goals: int = 0
    home_reds: int = 0
    away_reds: int = 0

    def __post_init__(self) -> None:
        if not 0 <= self.minute <= self.duration:
            raise ValueError("minute must lie within the match")
        if min(self.home_goals, self.away_goals, self.home_reds, self.away_reds) < 0:
            raise ValueError("counts must be non-negative")

    @property
    def remaining_fraction(self) -> float:
        return (self.duration - self.minute) / self.duration

    @property
    def goal_difference(self) -> int:
        return self.home_goals - self.away_goals

    @property
    def is_pre_match(self) -> bool:
        """Kick-off not taken: minute 0, no goals, no cards (rates are unadjusted)."""
        return (
            self.minute == 0
            and self.home_goals == self.away_goals == 0
            and self.home_reds == self.away_reds == 0
        )


@dataclass(frozen=True, slots=True)
class LiveAdjustments:
    """Multipliers on the remaining scoring rate of a side (1.0 = no effect).

    Defaults match the simulator's red-card effects; score effects are off by default
    because the simulated feed has none.
    """

    red_card_own: float = 0.75
    red_card_opponent: float = 1.20
    trailing: float = 1.0
    leading: float = 1.0


@dataclass(frozen=True, slots=True)
class PlayerShare:
    """A player's share of his team's remaining goals (0 when he cannot play)."""

    player_id: str
    home: bool
    share: float
    has_scored: bool = False

    def __post_init__(self) -> None:
        if not 0 <= self.share <= 1:
            raise ValueError("share must be in [0, 1]")


@dataclass(frozen=True, slots=True)
class PricingConfig:
    margin: float = 0.06
    method: MarginMethod = MarginMethod.PROPORTIONAL
    min_odds: float = 1.01
    min_probability: float = 0.004
    total_lines: tuple[float, ...] = TOTAL_LINES
    handicap_lines: tuple[float, ...] = HANDICAP_LINES
    max_goals: int = DEFAULT_MAX_GOALS
    adjustments: LiveAdjustments = field(default_factory=LiveAdjustments)

    def __post_init__(self) -> None:
        if not 0 <= self.margin < 0.5:
            raise ValueError("margin must be in [0, 0.5)")
        if self.min_odds < 1:
            raise ValueError("min_odds must be at least 1")


# ---------------------------------------------------------------------------- outputs


@dataclass(frozen=True, slots=True)
class SelectionPrice:
    selection_id: str
    fair_probability: float
    implied_probability: float
    odds: float
    published: bool


@dataclass(frozen=True, slots=True)
class MarketPrice:
    market_type: MarketType
    line: float
    player_id: str
    selections: tuple[SelectionPrice, ...]
    push_probability: float = 0.0


# ---------------------------------------------------------------------------- score model


def check_rho(home: float, away: float, rho: float) -> None:
    """Raises if tau would be negative for these rates (the model would be invalid)."""
    taus = (1 - home * away * rho, 1 + home * rho, 1 + away * rho, 1 - rho)
    if min(taus) < 0:
        raise ValueError(f"rho={rho} is outside the valid range for rates {home}, {away}")


def dixon_coles_tau(x: int, y: int, home: float, away: float, rho: float) -> float:
    """Low-score correction of Dixon and Coles (1997)."""
    if x == 0 and y == 0:
        return 1 - home * away * rho
    if x == 0 and y == 1:
        return 1 + home * rho
    if x == 1 and y == 0:
        return 1 + away * rho
    if x == 1 and y == 1:
        return 1 - rho
    return 1.0


def score_matrix(
    home: float, away: float, rho: float = 0.0, max_goals: int = DEFAULT_MAX_GOALS
) -> NDArray[np.float64]:
    """P[i, j] = probability that home scores i and away scores j more goals.

    Truncated at ``max_goals`` and renormalised so the matrix sums to exactly 1.
    """
    check_rho(home, away, rho)
    goals = np.arange(max_goals + 1)
    matrix = np.outer(poisson.pmf(goals, home), poisson.pmf(goals, away))
    for x in (0, 1):
        for y in (0, 1):
            matrix[x, y] *= dixon_coles_tau(x, y, home, away, rho)
    total = matrix.sum()
    if total <= 0:
        raise ValueError("score matrix has no mass")
    return np.asarray(matrix / total, dtype=np.float64)


def remaining_rates(
    rates: MatchRates, state: MatchState, adjustments: LiveAdjustments
) -> tuple[float, float]:
    """Expected goals still to come for each side (rule 2)."""
    fraction = state.remaining_fraction
    home = rates.home * fraction
    away = rates.away * fraction
    home *= adjustments.red_card_own**state.home_reds
    home *= adjustments.red_card_opponent**state.away_reds
    away *= adjustments.red_card_own**state.away_reds
    away *= adjustments.red_card_opponent**state.home_reds
    if state.goal_difference < 0:
        home *= adjustments.trailing
        away *= adjustments.leading
    elif state.goal_difference > 0:
        home *= adjustments.leading
        away *= adjustments.trailing
    return home, away


def final_score_distribution(
    rates: MatchRates, state: MatchState, config: PricingConfig
) -> NDArray[np.float64]:
    """Matrix of the *remaining* goals; add the current score to read final scores.

    The low-score correction only applies to a true pre-match state (see `is_pre_match`): in
    play it would describe the already-played part of the match.
    """
    home, away = remaining_rates(rates, state, config.adjustments)
    rho = rates.rho if state.is_pre_match else 0.0
    if home == 0 and away == 0:
        matrix = np.zeros((config.max_goals + 1, config.max_goals + 1))
        matrix[0, 0] = 1.0
        return matrix
    return score_matrix(home, away, rho, config.max_goals)


# ---------------------------------------------------------------------------- margins


def apply_margin(
    probabilities: Sequence[float], margin: float, method: MarginMethod
) -> list[float]:
    """Implied probabilities summing to 1 + margin (rule 3).

    A decided market (one outcome with probability 1) gets no margin: no method can add
    margin to it, and it is not published anyway.
    """
    p = [float(x) for x in probabilities]
    if any(x < 0 for x in p) or not isclose(sum(p), 1.0, abs_tol=1e-9):
        raise ValueError("fair probabilities must be non-negative and sum to 1")
    target = 1 + margin
    if target <= 1.0 or max(p) >= 1 - 1e-12:
        # No margin to add (also when 1 + margin rounds to 1 in floating point).
        return p
    if method is MarginMethod.PROPORTIONAL:
        return [x * target for x in p]
    if method is MarginMethod.POWER:
        positive = [x for x in p if x > 0]

        def power_gap(k: float) -> float:
            return float(sum(x**k for x in positive)) - target

        if power_gap(1.0) >= 0:  # target indistinguishable from the fair booksum
            return p
        k = brentq(power_gap, 1e-9, 1.0, xtol=_SOLVER_TOLERANCE)
        return [x**k if x > 0 else 0.0 for x in p]

    def shin_terms(z: float) -> list[float]:
        return [sqrt(z * x + (1 - z) * x * x) for x in p]

    def shin_gap(z: float) -> float:
        return sum(shin_terms(z)) ** 2 - target

    if sum(sqrt(x) for x in p) ** 2 < target:
        # Shin's booksum peaks at (sum sqrt(p))**2 as z -> 1; a nearly decided market
        # cannot carry a larger margin, so it falls back to the proportional method.
        return [x * target for x in p]
    if shin_gap(0.0) >= 0:
        return p
    z = brentq(shin_gap, 0.0, 1.0 - 1e-12, xtol=_SOLVER_TOLERANCE)
    terms = shin_terms(z)
    scale = sum(terms)
    return [scale * t for t in terms]


def price_selections(
    ids: Sequence[str], fair: Sequence[float], config: PricingConfig
) -> tuple[SelectionPrice, ...]:
    implied = apply_margin(fair, config.margin, config.method)
    out = []
    for selection_id, p, q in zip(ids, fair, implied, strict=True):
        published = p >= config.min_probability
        odds = max(config.min_odds, 1 / q) if q > 0 else float("inf")
        out.append(SelectionPrice(selection_id, p, q, odds, published))
    return tuple(out)


# ---------------------------------------------------------------------------- markets


def _final_totals(matrix: NDArray[np.float64], state: MatchState) -> NDArray[np.float64]:
    n = matrix.shape[0]
    totals = np.add.outer(np.arange(n), np.arange(n)) + state.home_goals + state.away_goals
    return np.asarray(totals, dtype=np.float64)


def _final_difference(matrix: NDArray[np.float64], state: MatchState) -> NDArray[np.float64]:
    n = matrix.shape[0]
    diff = np.subtract.outer(np.arange(n), np.arange(n)) + state.goal_difference
    return np.asarray(diff, dtype=np.float64)


def _clean(values: Sequence[float]) -> list[float]:
    """Clips round-off so probabilities stay in [0, 1] and sum to 1."""
    clipped = [min(max(float(v), 0.0), 1.0) for v in values]
    total = sum(clipped)
    return [v / total for v in clipped]


def match_result(
    matrix: NDArray[np.float64], state: MatchState, config: PricingConfig
) -> MarketPrice:
    diff = _final_difference(matrix, state)
    fair = _clean([matrix[diff > 0].sum(), matrix[diff == 0].sum(), matrix[diff < 0].sum()])
    return MarketPrice(
        MarketType.MATCH_RESULT, 0.0, "", price_selections(("HOME", "DRAW", "AWAY"), fair, config)
    )


def total_goals(
    matrix: NDArray[np.float64], state: MatchState, line: float, config: PricingConfig
) -> MarketPrice:
    if line * 2 % 2 != 1:
        raise ValueError("total lines are half-goal lines such as 2.5")
    totals = _final_totals(matrix, state)
    over = matrix[totals > line].sum()
    fair = _clean([over, 1 - over])
    return MarketPrice(
        MarketType.TOTAL_GOALS, line, "", price_selections(("OVER", "UNDER"), fair, config)
    )


def asian_handicap(
    matrix: NDArray[np.float64], state: MatchState, line: float, config: PricingConfig
) -> MarketPrice:
    """Handicap `line` added to the home side's goals. A whole line can push (stake back);
    the two selections are then priced on the outcomes that are not a push."""
    if (line * 2) % 1 != 0:
        raise ValueError("handicap lines move in half-goal steps")
    adjusted = _final_difference(matrix, state) + line
    win = float(matrix[adjusted > 0].sum())
    push = float(matrix[adjusted == 0].sum())
    lose = float(matrix[adjusted < 0].sum())
    decided = win + lose
    fair = _clean([win / decided, lose / decided]) if decided > 0 else [0.5, 0.5]
    return MarketPrice(
        MarketType.ASIAN_HANDICAP,
        line,
        "",
        price_selections(("HOME", "AWAY"), fair, config),
        push_probability=push,
    )


def both_teams_to_score(
    matrix: NDArray[np.float64], state: MatchState, config: PricingConfig
) -> MarketPrice:
    n = matrix.shape[0]
    home_final = np.arange(n)[:, None] + state.home_goals
    away_final = np.arange(n)[None, :] + state.away_goals
    yes = float(matrix[(home_final > 0) & (away_final > 0)].sum())
    fair = _clean([yes, 1 - yes])
    return MarketPrice(
        MarketType.BOTH_TEAMS_TO_SCORE, 0.0, "", price_selections(("YES", "NO"), fair, config)
    )


def player_to_score(
    player: PlayerShare, remaining: tuple[float, float], config: PricingConfig
) -> MarketPrice:
    """P(scores at least once) = 1 - exp(-share * team's remaining rate) (Poisson thinning).

    The low-score correction is ignored here: it changes the joint law of the two teams'
    goals, not how one team's goals split among its players.
    """
    if player.has_scored:
        yes = 1.0
    else:
        team_rate = remaining[0] if player.home else remaining[1]
        yes = 1 - exp(-player.share * team_rate)
    fair = _clean([yes, 1 - yes])
    return MarketPrice(
        MarketType.PLAYER_TO_SCORE,
        0.0,
        player.player_id,
        price_selections(("YES", "NO"), fair, config),
    )


def price_match(
    rates: MatchRates,
    state: MatchState | None = None,
    config: PricingConfig | None = None,
    players: Sequence[PlayerShare] = (),
) -> list[MarketPrice]:
    """Every market of rule 1 for one match, in a fixed order."""
    state = state or MatchState()
    config = config or PricingConfig()
    matrix = final_score_distribution(rates, state, config)
    remaining = remaining_rates(rates, state, config.adjustments)
    markets = [match_result(matrix, state, config)]
    markets += [total_goals(matrix, state, line, config) for line in config.total_lines]
    markets += [asian_handicap(matrix, state, line, config) for line in config.handicap_lines]
    markets.append(both_teams_to_score(matrix, state, config))
    markets += [player_to_score(player, remaining, config) for player in players]
    return markets
