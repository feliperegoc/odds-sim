"""Training logic without I/O: split, fit both models, compare, build the champion's table.

The pipeline (``odds_quant.pipeline``) wires these steps to the data lake, MLflow, Kafka and
Valkey; everything here is testable on an in-memory history.
"""

from dataclasses import dataclass, field
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

import numpy as np
import polars as pl
from google.protobuf.timestamp_pb2 import Timestamp

from feed_simulator.app.config import load_league
from feed_simulator.domain.events import Side
from odds_quant import dixon_coles as dc
from odds_quant.challenger import Challenger, ChallengerConfig, side_rows
from odds_quant.evaluation import Comparison, Scores, compare, forecast_from_rates, score
from odds_quant.reference_pricing import MatchRates
from oddsim.v1 import model_parameters_pb2

CHAMPION = "dixon-coles"
CHALLENGER = "lightgbm"


@dataclass(frozen=True, slots=True)
class TrainingConfig:
    history_id: str = "synthetic-v1"
    model_name: str = "odds-score-model"
    test_seasons: int = 6
    bootstrap_resamples: int = 2000
    seed: int = 0
    challenger: ChallengerConfig = field(default_factory=ChallengerConfig)
    # League that generated a synthetic history: its true rates give the best achievable
    # scores ("oracle"), a yardstick no real dataset offers. None for real data.
    oracle_league: Path | None = None


@dataclass(frozen=True, slots=True)
class EvaluationReport:
    champion: Scores
    challenger: Scores
    comparison: Comparison
    train_matches: int
    test_matches: int
    oracle: Scores | None = None

    @property
    def winner(self) -> str:
        return CHALLENGER if self.comparison.challenger_wins else CHAMPION

    @property
    def winner_scores(self) -> Scores:
        return self.challenger if self.winner == CHALLENGER else self.champion

    def metrics(self) -> dict[str, float]:
        out = {f"{CHAMPION}.{k}": v for k, v in self.champion.as_dict().items()}
        out |= {f"{CHALLENGER}.{k}": v for k, v in self.challenger.as_dict().items()}
        if self.oracle is not None:
            out |= {f"oracle.{k}": v for k, v in self.oracle.as_dict().items()}
        out |= {
            "rps_difference": self.comparison.mean_difference,
            "rps_difference_ci_low": self.comparison.low,
            "rps_difference_ci_high": self.comparison.high,
        }
        return out


@dataclass(frozen=True, slots=True)
class PlayerShare:
    """A player's share of his team's goals in the matches he played."""

    player_id: str
    team_id: str
    share: float
    appearances: int


def player_shares(history: pl.DataFrame, min_appearances: int = 10) -> list[PlayerShare]:
    """share = goals by the player / goals by his team in the matches he took part in.

    Abandoned matches are skipped; players with fewer than `min_appearances` get no estimate.
    """
    goals: dict[tuple[str, str], int] = {}
    team_goals: dict[tuple[str, str], int] = {}
    appearances: dict[tuple[str, str], int] = {}
    for row in completed(history).iter_rows(named=True):
        for side in ("home", "away"):
            team = row[f"{side}_id"]
            scored = row[f"{side}_goals"]
            for player in set(row[f"{side}_lineup"]):
                key = (player, team)
                appearances[key] = appearances.get(key, 0) + 1
                team_goals[key] = team_goals.get(key, 0) + scored
            for scorer in row[f"{side}_scorers"]:
                goals[(scorer, team)] = goals.get((scorer, team), 0) + 1
    shares = []
    for (player, team), count in sorted(appearances.items()):
        if count < min_appearances or team_goals[(player, team)] == 0:
            continue
        share = goals.get((player, team), 0) / team_goals[(player, team)]
        shares.append(PlayerShare(player, team, share, count))
    return shares


@dataclass(frozen=True, slots=True)
class PairTable:
    """Expected goals for every ordered pair of teams, from the winning model."""

    algorithm: str
    rho: float
    pairs: dict[tuple[str, str], tuple[float, float]]
    players: tuple[PlayerShare, ...] = ()

    def rates(self, home: str, away: str) -> MatchRates:
        h, a = self.pairs[(home, away)]
        return MatchRates(h, a, self.rho)


def completed(history: pl.DataFrame) -> pl.DataFrame:
    """Abandoned matches have no final result to learn from."""
    return history.filter(pl.col("completed")).sort(["kickoff", "match_id"])


def split(history: pl.DataFrame, test_seasons: int) -> tuple[pl.DataFrame, pl.DataFrame]:
    """Time split: the last `test_seasons` seasons are never seen in training."""
    last = int(history["season"].max())  # type: ignore[arg-type]
    cutoff = last - test_seasons + 1
    train = history.filter(pl.col("season") < cutoff)
    test = history.filter(pl.col("season") >= cutoff)
    if train.is_empty() or test.is_empty():
        raise ValueError("history too short for the requested test seasons")
    return train, test


def fit_dixon_coles(frame: pl.DataFrame) -> dc.DixonColesParameters:
    return dc.fit(
        dc.Matches.from_rows(
            frame["home_id"].to_list(),
            frame["away_id"].to_list(),
            frame["home_goals"].to_list(),
            frame["away_goals"].to_list(),
        )
    )


def teams_of(history: pl.DataFrame) -> list[str]:
    return sorted(set(history["home_id"].to_list()) | set(history["away_id"].to_list()))


def evaluate(history: pl.DataFrame, config: TrainingConfig) -> EvaluationReport:
    data = completed(history)
    train, test = split(data, config.test_seasons)
    home_goals = test["home_goals"].to_numpy()
    away_goals = test["away_goals"].to_numpy()

    params = fit_dixon_coles(train)
    champion = score(
        forecast_from_rates(
            [params.rates(h, a) for h, a in zip(test["home_id"], test["away_id"], strict=True)]
        ),
        home_goals,
        away_goals,
    )

    teams = teams_of(data)
    rows = side_rows(data, teams, config.challenger.window)
    test_ids = set(test["match_id"].to_list())
    model = Challenger(config.challenger, teams).fit(
        rows.filter(~pl.col("match_id").is_in(test_ids))
    )
    test_rows = rows.filter(pl.col("match_id").is_in(test_ids))
    predicted = model.predict(test_rows)
    ids = test_rows["match_id"].to_list()
    by_match = {ids[k]: MatchRates(predicted[k], predicted[k + 1]) for k in range(0, len(ids), 2)}
    challenger = score(
        forecast_from_rates([by_match[m] for m in test["match_id"].to_list()]),
        home_goals,
        away_goals,
    )
    comparison = compare(
        champion.rps_per_match, challenger.rps_per_match, config.bootstrap_resamples, config.seed
    )
    oracle = None
    if config.oracle_league is not None:
        league = load_league(config.oracle_league)
        teams_by_id = {team.id: team for team in league.teams}
        true_rates = [
            MatchRates(
                league.rules.expected_goals(teams_by_id[h], teams_by_id[a], Side.HOME),
                league.rules.expected_goals(teams_by_id[h], teams_by_id[a], Side.AWAY),
            )
            for h, a in zip(test["home_id"], test["away_id"], strict=True)
        ]
        oracle = score(forecast_from_rates(true_rates), home_goals, away_goals)
    return EvaluationReport(champion, challenger, comparison, train.height, test.height, oracle)


def champion_table(history: pl.DataFrame, winner: str, config: TrainingConfig) -> PairTable:
    """Refits the winner on the whole history and prices every ordered pair."""
    data = completed(history)
    teams = teams_of(data)
    if winner == CHAMPION:
        params = fit_dixon_coles(data)
        pairs = {}
        for home in teams:
            for away in teams:
                if home != away:
                    rates = params.rates(home, away)
                    pairs[(home, away)] = (rates.home, rates.away)
        return PairTable(CHAMPION, params.rho, pairs, tuple(player_shares(data)))
    rows = side_rows(data, teams, config.challenger.window)
    model = Challenger(config.challenger, teams).fit(rows)
    return PairTable(CHALLENGER, 0.0, model.pair_rates(data), tuple(player_shares(data)))


def to_proto(
    table: PairTable,
    *,
    model_name: str,
    version: str,
    run_id: str,
    history_id: str,
    metrics: dict[str, float],
    trained_at: datetime | None = None,
) -> model_parameters_pb2.ModelParameters:
    stamp = Timestamp()
    stamp.FromDatetime(trained_at or datetime.now(UTC))
    return model_parameters_pb2.ModelParameters(
        model_name=model_name,
        version=version,
        algorithm=table.algorithm,
        rho=table.rho,
        pairs=[
            model_parameters_pb2.PairRates(
                home_team_id=h, away_team_id=a, home_rate=rates[0], away_rate=rates[1]
            )
            for (h, a), rates in sorted(table.pairs.items())
        ],
        mlflow_run_id=run_id,
        history_id=history_id,
        metrics=metrics,
        trained_at=stamp,
        player_shares=[
            model_parameters_pb2.PlayerScoringShare(
                player_id=p.player_id, team_id=p.team_id, share=p.share, appearances=p.appearances
            )
            for p in table.players
        ],
    )


def to_json(message: model_parameters_pb2.ModelParameters) -> dict[str, Any]:
    """Versioned JSON form, kept in Valkey and as an MLflow artifact."""
    return {
        "schema": "oddsim.v1.ModelParameters",
        "model_name": message.model_name,
        "version": message.version,
        "algorithm": message.algorithm,
        "rho": message.rho,
        "mlflow_run_id": message.mlflow_run_id,
        "history_id": message.history_id,
        "trained_at": message.trained_at.ToJsonString(),
        "metrics": dict(sorted(message.metrics.items())),
        "player_shares": [
            {
                "player": p.player_id,
                "team": p.team_id,
                "share": p.share,
                "appearances": p.appearances,
            }
            for p in message.player_shares
        ],
        "pairs": [
            {
                "home": p.home_team_id,
                "away": p.away_team_id,
                "home_rate": p.home_rate,
                "away_rate": p.away_rate,
            }
            for p in message.pairs
        ],
    }


def mean_rates(table: PairTable) -> tuple[float, float]:
    values = np.array(list(table.pairs.values()))
    return float(values[:, 0].mean()), float(values[:, 1].mean())
