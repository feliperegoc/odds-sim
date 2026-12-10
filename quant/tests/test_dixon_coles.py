"""Dixon-Coles: exact gradient, recovery of known strengths and of rho."""

from math import exp, log

import numpy as np
import polars as pl
import pytest
from scipy.optimize import approx_fprime

from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from odds_quant import dixon_coles as dc
from odds_quant.history import HistorySpec, simulate_history
from odds_quant.reference_pricing import score_matrix


def _sample_dixon_coles(
    teams: list[str],
    attack: np.ndarray,
    defence: np.ndarray,
    c: float,
    h: float,
    rho: float,
    rounds: int,
    seed: int,
) -> dc.Matches:
    rng = np.random.default_rng(seed)
    home_ids, away_ids, hg, ag = [], [], [], []
    for _ in range(rounds):
        for i, home in enumerate(teams):
            for j, away in enumerate(teams):
                if i == j:
                    continue
                lam = exp(c + h + attack[i] + defence[j])
                mu = exp(c + attack[j] + defence[i])
                matrix = score_matrix(lam, mu, rho, max_goals=10)
                cell = rng.choice(matrix.size, p=matrix.ravel())
                home_ids.append(home)
                away_ids.append(away)
                hg.append(cell // matrix.shape[1])
                ag.append(cell % matrix.shape[1])
    return dc.Matches.from_rows(home_ids, away_ids, hg, ag)


def test_gradient_matches_finite_differences() -> None:
    teams = ["a", "b", "c", "d"]
    data = _sample_dixon_coles(
        teams,
        np.array([0.2, 0.0, -0.1, -0.1]),
        np.array([-0.2, 0.1, 0.0, 0.1]),
        0.2,
        0.25,
        -0.08,
        5,
        seed=1,
    )
    theta = np.random.default_rng(3).normal(0, 0.1, 2 * len(teams) + 3)
    theta[-1] = -0.05
    _, analytic = dc.negative_log_likelihood(theta, data)
    numeric = approx_fprime(theta, lambda t: dc.negative_log_likelihood(t, data)[0], 1e-6)
    # Raw attack/defence directions are only defined up to their mean (sum-zero constraint).
    n = len(teams)
    for block in (slice(2, 2 + n), slice(2 + n, 2 + 2 * n)):
        numeric[block] -= numeric[block].mean()
    assert analytic == pytest.approx(numeric, rel=1e-4, abs=1e-4)


def test_fit_recovers_rho_from_dixon_coles_data() -> None:
    teams = [f"t{i}" for i in range(8)]
    attack = np.linspace(-0.3, 0.3, 8)
    defence = -attack / 2
    data = _sample_dixon_coles(teams, attack, defence, 0.15, 0.22, -0.10, 40, seed=7)
    params = dc.fit(data)
    assert params.rho == pytest.approx(-0.10, abs=0.04)
    assert params.home_multiplier == pytest.approx(exp(0.22), rel=0.03)


def test_rates_are_consistent_with_parameters() -> None:
    params = dc.DixonColesParameters(
        teams=("a", "b"),
        intercept=0.1,
        home_advantage=0.2,
        attack=(0.3, -0.3),
        defence=(-0.1, 0.1),
        rho=-0.05,
        log_likelihood=0.0,
        matches=10,
    )
    rates = params.rates("a", "b")
    assert rates.home == pytest.approx(exp(0.1 + 0.2 + 0.3 + 0.1))
    assert rates.away == pytest.approx(exp(0.1 - 0.3 - 0.1))
    assert rates.rho == -0.05


def test_too_little_data_is_rejected() -> None:
    with pytest.raises(ValueError, match="at least"):
        dc.fit(dc.Matches.from_rows(["a"], ["b"], [1], [0]))


def test_time_decay_weights() -> None:
    assert dc.time_decay_weights([0, 100], 0.0).tolist() == [1.0, 1.0]
    weights = dc.time_decay_weights([0, 100, 200], 0.005)
    assert weights[0] == 1 and weights[0] > weights[1] > weights[2]


@pytest.mark.slow
def test_recovers_simulator_strengths_within_five_percent() -> None:
    """60 seasons (about 22,800 matches) of simulated history; every attack and defence
    within 5% of the truth, base rate and home advantage within 3%."""
    league = load_league(DEFAULT_LEAGUE_PATH)
    history = simulate_history(league, HistorySpec(seasons=60, seed=2024))
    done = history.filter(pl.col("completed"))
    params = dc.fit(
        dc.Matches.from_rows(
            done["home_id"].to_list(),
            done["away_id"].to_list(),
            done["home_goals"].to_list(),
            done["away_goals"].to_list(),
        )
    )
    true = {team.id: (team.attack, team.defense) for team in league.teams}
    mean_log_attack = np.mean([log(a) for a, _ in true.values()])
    mean_log_defence = np.mean([log(d) for _, d in true.values()])
    for team, (attack, defence) in params.strengths().items():
        true_attack = exp(log(true[team][0]) - mean_log_attack)
        true_defence = exp(log(true[team][1]) - mean_log_defence)
        assert attack == pytest.approx(true_attack, rel=0.05), f"{team} attack"
        assert defence == pytest.approx(true_defence, rel=0.05), f"{team} defence"
    true_base = league.rules.base_goals_per_90 * exp(mean_log_attack + mean_log_defence)
    assert params.base_goals == pytest.approx(true_base, rel=0.03)
    assert params.home_multiplier == pytest.approx(league.rules.home_advantage, rel=0.03)
    assert abs(params.rho) < 0.03  # the simulator has no low-score correlation


def test_recovery_errors_are_zero_for_the_true_parameters() -> None:
    from odds_quant.recovery import recovery_errors

    league = load_league(DEFAULT_LEAGUE_PATH)
    mean_attack = np.mean([log(t.attack) for t in league.teams])
    mean_defence = np.mean([log(t.defense) for t in league.teams])
    truth = dc.DixonColesParameters(
        teams=tuple(t.id for t in league.teams),
        intercept=log(league.rules.base_goals_per_90) + mean_attack + mean_defence,
        home_advantage=log(league.rules.home_advantage),
        attack=tuple(log(t.attack) - mean_attack for t in league.teams),
        defence=tuple(log(t.defense) - mean_defence for t in league.teams),
        rho=0.0,
        log_likelihood=0.0,
        matches=0,
    )
    errors = recovery_errors(league, truth)
    assert errors["strength_error_max"] == pytest.approx(0, abs=1e-12)
    assert errors["base_error"] == pytest.approx(0, abs=1e-12)
    assert errors["home_advantage_error"] == pytest.approx(0, abs=1e-12)
