"""How well Dixon-Coles recovers the simulator's true strengths (`odds-recovery`)."""

import argparse
import json
from collections.abc import Sequence
from math import exp, log

import numpy as np
import polars as pl

from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from feed_simulator.domain.models import League
from odds_quant.dixon_coles import DixonColesParameters
from odds_quant.history import HistorySpec, simulate_history
from odds_quant.training import completed, fit_dixon_coles


def recovery_errors(league: League, params: DixonColesParameters) -> dict[str, float]:
    """Relative errors of every attack and defence (sum-zero normalised), base and home."""
    true = {team.id: (team.attack, team.defense) for team in league.teams}
    mean_attack = float(np.mean([log(a) for a, _ in true.values()]))
    mean_defence = float(np.mean([log(d) for _, d in true.values()]))
    errors = []
    for team, (attack, defence) in params.strengths().items():
        errors.append(abs(attack / exp(log(true[team][0]) - mean_attack) - 1))
        errors.append(abs(defence / exp(log(true[team][1]) - mean_defence) - 1))
    true_base = league.rules.base_goals_per_90 * exp(mean_attack + mean_defence)
    return {
        "strength_error_mean": float(np.mean(errors)),
        "strength_error_max": float(np.max(errors)),
        "base_error": abs(params.base_goals / true_base - 1),
        "home_advantage_error": abs(params.home_multiplier / league.rules.home_advantage - 1),
        "rho": params.rho,
    }


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="odds-recovery", description=__doc__)
    parser.add_argument("--seasons", type=int, default=60)
    parser.add_argument("--seed", type=int, default=2024)
    args = parser.parse_args(argv)
    league = load_league(DEFAULT_LEAGUE_PATH)
    history = completed(simulate_history(league, HistorySpec(seasons=args.seasons, seed=args.seed)))
    result = recovery_errors(league, fit_dixon_coles(history))
    result |= {"matches": float(history.filter(pl.col("completed")).height)}
    print(json.dumps({k: round(v, 5) for k, v in result.items()}, indent=2))
    return 0
