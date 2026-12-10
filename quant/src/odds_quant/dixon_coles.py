"""Dixon-Coles model: team strengths estimated by maximum likelihood.

Model (Dixon and Coles, 1997)
-----------------------------
For a match of home team i against away team j:

    log lambda = c + h + a_i + d_j        (expected home goals)
    log mu     = c     + a_j + d_i        (expected away goals)

* ``c`` is the log of the base scoring rate, ``h`` the log of the home advantage;
* ``a_t`` is team t's attack and ``d_t`` its defence (higher ``d`` concedes more);
* attacks and defences each sum to zero, which makes the parameters identifiable.

The two scores are Poisson with those means, except that the four low scores are
re-weighted by tau(x, y; lambda, mu, rho) (see ``reference_pricing.dixon_coles_tau``):
rho < 0 makes 0-0 and 1-1 more likely than independent Poisson laws predict.

Each match can carry a weight; ``time_decay`` gives w = exp(-xi * age_in_days), so recent
matches count more. The fit maximises the weighted log-likelihood with L-BFGS-B and an
exact gradient.

These are the same multiplicative strengths the simulator uses
(home = base * home_advantage * attack_i * defense_j), so a fit on simulated history can be
checked against the true values.
"""

from collections.abc import Sequence
from dataclasses import dataclass
from math import exp, log

import numpy as np
from numpy.typing import NDArray
from scipy.optimize import minimize
from scipy.special import gammaln

from odds_quant.reference_pricing import MatchRates

RHO_BOUNDS = (-0.25, 0.25)
_EPS = 1e-12


@dataclass(frozen=True, slots=True)
class Matches:
    """Results as aligned arrays; team indices refer to ``teams``."""

    teams: tuple[str, ...]
    home: NDArray[np.int64]
    away: NDArray[np.int64]
    home_goals: NDArray[np.int64]
    away_goals: NDArray[np.int64]
    weights: NDArray[np.float64]

    @classmethod
    def from_rows(
        cls,
        home_ids: Sequence[str],
        away_ids: Sequence[str],
        home_goals: Sequence[int],
        away_goals: Sequence[int],
        weights: Sequence[float] | None = None,
    ) -> "Matches":
        teams = tuple(sorted(set(home_ids) | set(away_ids)))
        index = {team: i for i, team in enumerate(teams)}
        n = len(home_ids)
        return cls(
            teams=teams,
            home=np.array([index[t] for t in home_ids], dtype=np.int64),
            away=np.array([index[t] for t in away_ids], dtype=np.int64),
            home_goals=np.asarray(home_goals, dtype=np.int64),
            away_goals=np.asarray(away_goals, dtype=np.int64),
            weights=np.ones(n) if weights is None else np.asarray(weights, dtype=np.float64),
        )


@dataclass(frozen=True, slots=True)
class DixonColesParameters:
    teams: tuple[str, ...]
    intercept: float  # c
    home_advantage: float  # h
    attack: tuple[float, ...]  # a_t, sum zero
    defence: tuple[float, ...]  # d_t, sum zero
    rho: float
    log_likelihood: float
    matches: int

    def rates(self, home: str, away: str) -> MatchRates:
        i, j = self.teams.index(home), self.teams.index(away)
        lam = exp(self.intercept + self.home_advantage + self.attack[i] + self.defence[j])
        mu = exp(self.intercept + self.attack[j] + self.defence[i])
        return MatchRates(lam, mu, self.rho)

    def strengths(self) -> dict[str, tuple[float, float]]:
        """Multiplicative (attack, defence) per team, comparable with the simulator's."""
        return {
            team: (exp(a), exp(d))
            for team, a, d in zip(self.teams, self.attack, self.defence, strict=True)
        }

    @property
    def base_goals(self) -> float:
        return exp(self.intercept)

    @property
    def home_multiplier(self) -> float:
        return exp(self.home_advantage)


def _unpack(
    theta: NDArray[np.float64], n: int
) -> tuple[float, float, NDArray[np.float64], NDArray[np.float64], float]:
    c, h = theta[0], theta[1]
    attack = theta[2 : 2 + n] - theta[2 : 2 + n].mean()
    defence = theta[2 + n : 2 + 2 * n] - theta[2 + n : 2 + 2 * n].mean()
    return float(c), float(h), attack, defence, float(theta[-1])


def negative_log_likelihood(
    theta: NDArray[np.float64], data: Matches
) -> tuple[float, NDArray[np.float64]]:
    """Weighted negative log-likelihood and its exact gradient.

    theta = [c, h, attack_raw (n), defence_raw (n), rho]; the raw vectors are centred
    inside, so the gradient is projected onto the sum-zero subspace.
    """
    n = len(data.teams)
    c, h, attack, defence, rho = _unpack(theta, n)
    x, y, w = data.home_goals, data.away_goals, data.weights
    eta_home = c + h + attack[data.home] + defence[data.away]
    eta_away = c + attack[data.away] + defence[data.home]
    lam, mu = np.exp(eta_home), np.exp(eta_away)

    tau = np.ones_like(lam)
    d_tau_lam = np.zeros_like(lam)  # d log tau / d eta_home
    d_tau_mu = np.zeros_like(lam)  # d log tau / d eta_away
    d_tau_rho = np.zeros_like(lam)  # d log tau / d rho
    m00 = (x == 0) & (y == 0)
    m01 = (x == 0) & (y == 1)
    m10 = (x == 1) & (y == 0)
    m11 = (x == 1) & (y == 1)
    tau[m00] = 1 - lam[m00] * mu[m00] * rho
    tau[m01] = 1 + lam[m01] * rho
    tau[m10] = 1 + mu[m10] * rho
    tau[m11] = 1 - rho
    if np.any(tau <= 0):
        return float("inf"), np.zeros_like(theta)
    d_tau_lam[m00] = -lam[m00] * mu[m00] * rho / tau[m00]
    d_tau_mu[m00] = d_tau_lam[m00]
    d_tau_lam[m01] = lam[m01] * rho / tau[m01]
    d_tau_mu[m10] = mu[m10] * rho / tau[m10]
    d_tau_rho[m00] = -lam[m00] * mu[m00] / tau[m00]
    d_tau_rho[m01] = lam[m01] / tau[m01]
    d_tau_rho[m10] = mu[m10] / tau[m10]
    d_tau_rho[m11] = -1 / tau[m11]

    log_lik = np.log(tau) + x * eta_home - lam - gammaln(x + 1) + y * eta_away - mu - gammaln(y + 1)
    value = -float(np.sum(w * log_lik))

    g_home = w * (x - lam + d_tau_lam)  # d loglik / d eta_home
    g_away = w * (y - mu + d_tau_mu)  # d loglik / d eta_away
    grad_attack = np.bincount(data.home, g_home, n) + np.bincount(data.away, g_away, n)
    grad_defence = np.bincount(data.away, g_home, n) + np.bincount(data.home, g_away, n)
    grad = np.concatenate(
        [
            [g_home.sum() + g_away.sum(), g_home.sum()],
            grad_attack - grad_attack.mean(),
            grad_defence - grad_defence.mean(),
            [float(np.sum(w * d_tau_rho))],
        ]
    )
    return value, -grad


def fit(data: Matches, rho_bounds: tuple[float, float] = RHO_BOUNDS) -> DixonColesParameters:
    """Maximum-likelihood fit. Raises if the optimiser does not converge."""
    n = len(data.teams)
    if n < 2 or len(data.home) < n:
        raise ValueError("need at least two teams and as many matches as teams")
    mean_goals = (data.home_goals.mean() + data.away_goals.mean()) / 2
    theta0 = np.zeros(2 * n + 3)
    theta0[0] = log(max(mean_goals, _EPS))
    bounds = [(None, None)] * (2 * n + 2) + [rho_bounds]
    result = minimize(
        negative_log_likelihood,
        theta0,
        args=(data,),
        jac=True,
        method="L-BFGS-B",
        bounds=bounds,
        options={"maxiter": 2000, "gtol": 1e-8},
    )
    if not result.success:
        raise RuntimeError(f"Dixon-Coles fit did not converge: {result.message}")
    c, h, attack, defence, rho = _unpack(result.x, n)
    return DixonColesParameters(
        teams=data.teams,
        intercept=c,
        home_advantage=h,
        attack=tuple(float(v) for v in attack),
        defence=tuple(float(v) for v in defence),
        rho=rho,
        log_likelihood=-float(result.fun),
        matches=len(data.home),
    )


def time_decay_weights(ages_in_days: Sequence[float], xi: float) -> NDArray[np.float64]:
    """w = exp(-xi * age): xi = 0 weighs every match the same."""
    if xi < 0:
        raise ValueError("xi must be non-negative")
    return np.exp(-xi * np.asarray(ages_in_days, dtype=np.float64))
