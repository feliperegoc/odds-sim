"""Proper scoring rules for match-outcome probabilities and the promotion rule.

* log-loss: -log of the probability given to what happened (lower is better);
* RPS (ranked probability score) for 1X2: mean squared distance between cumulative forecast
  and cumulative outcome over the ordered outcomes home < draw < away; it rewards putting
  probability *near* the result, unlike log-loss;
* calibration error (ECE): average gap between forecast and observed frequency in 10 bins.

A challenger replaces the champion only if its mean RPS is lower and the 95% bootstrap
interval of the difference lies entirely below zero.
"""

from collections.abc import Sequence
from dataclasses import dataclass

import numpy as np
from numpy.typing import NDArray

from odds_quant.reference_pricing import MatchRates, score_matrix

_CLIP = 1e-12


@dataclass(frozen=True, slots=True)
class Forecast:
    """1X2 and over-2.5 probabilities for a set of matches."""

    home: NDArray[np.float64]
    draw: NDArray[np.float64]
    away: NDArray[np.float64]
    over_2_5: NDArray[np.float64]


@dataclass(frozen=True, slots=True)
class Scores:
    log_loss_1x2: float
    rps_1x2: float
    log_loss_over_2_5: float
    calibration_error_home: float
    rps_per_match: NDArray[np.float64]

    def as_dict(self) -> dict[str, float]:
        return {
            "log_loss_1x2": self.log_loss_1x2,
            "rps_1x2": self.rps_1x2,
            "log_loss_over_2_5": self.log_loss_over_2_5,
            "calibration_error_home": self.calibration_error_home,
        }


def forecast_from_rates(rates: Sequence[MatchRates], max_goals: int = 12) -> Forecast:
    home, draw, away, over = [], [], [], []
    n = max_goals + 1
    diff = np.subtract.outer(np.arange(n), np.arange(n))
    total = np.add.outer(np.arange(n), np.arange(n))
    for r in rates:
        matrix = score_matrix(r.home, r.away, r.rho, max_goals)
        home.append(matrix[diff > 0].sum())
        draw.append(matrix[diff == 0].sum())
        away.append(matrix[diff < 0].sum())
        over.append(matrix[total > 2.5].sum())
    return Forecast(*(np.asarray(v, dtype=np.float64) for v in (home, draw, away, over)))


def outcome_index(
    home_goals: NDArray[np.int64], away_goals: NDArray[np.int64]
) -> NDArray[np.int64]:
    """0 home win, 1 draw, 2 away win."""
    return np.where(home_goals > away_goals, 0, np.where(home_goals == away_goals, 1, 2))


def ranked_probability_score(
    probs: NDArray[np.float64], outcomes: NDArray[np.int64]
) -> NDArray[np.float64]:
    """Per-match RPS for ordered outcomes; probs has shape (n, k)."""
    k = probs.shape[1]
    observed = np.zeros_like(probs)
    observed[np.arange(len(outcomes)), outcomes] = 1.0
    cumulative_gap = np.cumsum(probs, axis=1) - np.cumsum(observed, axis=1)
    return np.asarray(np.sum(cumulative_gap[:, :-1] ** 2, axis=1) / (k - 1), dtype=np.float64)


def calibration_error(probs: NDArray[np.float64], hits: NDArray[np.bool_], bins: int = 10) -> float:
    edges = np.linspace(0, 1, bins + 1)
    index = np.clip(np.digitize(probs, edges) - 1, 0, bins - 1)
    error = 0.0
    for b in range(bins):
        mask = index == b
        if mask.any():
            error += mask.mean() * abs(probs[mask].mean() - hits[mask].mean())
    return float(error)


def score(
    forecast: Forecast, home_goals: NDArray[np.int64], away_goals: NDArray[np.int64]
) -> Scores:
    outcomes = outcome_index(home_goals, away_goals)
    probs = np.column_stack([forecast.home, forecast.draw, forecast.away])
    picked = np.clip(probs[np.arange(len(outcomes)), outcomes], _CLIP, 1)
    over_hit = (home_goals + away_goals) > 2.5
    over_p = np.clip(np.where(over_hit, forecast.over_2_5, 1 - forecast.over_2_5), _CLIP, 1)
    rps = ranked_probability_score(probs, outcomes)
    return Scores(
        log_loss_1x2=float(-np.mean(np.log(picked))),
        rps_1x2=float(rps.mean()),
        log_loss_over_2_5=float(-np.mean(np.log(over_p))),
        calibration_error_home=calibration_error(forecast.home, outcomes == 0),
        rps_per_match=rps,
    )


@dataclass(frozen=True, slots=True)
class Comparison:
    mean_difference: float  # challenger RPS - champion RPS (negative favours challenger)
    low: float
    high: float

    @property
    def challenger_wins(self) -> bool:
        return self.high < 0


def compare(
    champion: NDArray[np.float64],
    challenger: NDArray[np.float64],
    resamples: int = 2000,
    seed: int = 0,
) -> Comparison:
    """Paired bootstrap of the mean RPS difference, 95% percentile interval."""
    if champion.shape != challenger.shape:
        raise ValueError("both models must be scored on the same matches")
    diff = challenger - champion
    rng = np.random.default_rng(seed)
    samples = rng.integers(0, len(diff), size=(resamples, len(diff)))
    means = diff[samples].mean(axis=1)
    low, high = np.percentile(means, [2.5, 97.5])
    return Comparison(float(diff.mean()), float(low), float(high))
