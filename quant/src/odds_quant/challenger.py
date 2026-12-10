"""LightGBM challenger: expected goals of each side from team form and identity.

Every match gives two rows, one per side, with features computed only from matches played
*before* it (no leakage): the side's and the opponent's average goals for and against over
their last ``window`` matches, whether the side plays at home, and both team ids as
categories. The target is the side's goals, fitted with a Poisson objective, so the
prediction is an expected-goals rate that plugs into the same score model as Dixon-Coles.
"""

from collections import defaultdict, deque
from dataclasses import dataclass

import lightgbm as lgb
import numpy as np
import polars as pl
from numpy.typing import NDArray

FEATURES = ("is_home", "team_for", "team_against", "opp_for", "opp_against", "team", "opp")
CATEGORICAL = ("team", "opp")


@dataclass(frozen=True, slots=True)
class ChallengerConfig:
    window: int = 10
    n_estimators: int = 300
    learning_rate: float = 0.03
    num_leaves: int = 15
    min_child_samples: int = 80
    seed: int = 7


def side_rows(history: pl.DataFrame, teams: list[str], window: int) -> pl.DataFrame:
    """Two rows per match (home side, away side) with pre-match rolling form."""
    index = {team: i for i, team in enumerate(teams)}
    scored: dict[str, deque[int]] = defaultdict(lambda: deque(maxlen=window))
    conceded: dict[str, deque[int]] = defaultdict(lambda: deque(maxlen=window))
    league_mean = float(
        history.select((pl.col("home_goals").mean() + pl.col("away_goals").mean()) / 2).item()
    )

    def form(team: str) -> tuple[float, float]:
        if not scored[team]:
            return league_mean, league_mean
        return float(np.mean(scored[team])), float(np.mean(conceded[team]))

    rows: list[dict[str, float | int | str]] = []
    ordered = history.sort(["kickoff", "match_id"])
    for match in ordered.iter_rows(named=True):
        home, away = match["home_id"], match["away_id"]
        (hf, ha), (af, aa) = form(home), form(away)
        rows.append(
            {
                "match_id": match["match_id"],
                "is_home": 1,
                "team_for": hf,
                "team_against": ha,
                "opp_for": af,
                "opp_against": aa,
                "team": index[home],
                "opp": index[away],
                "goals": match["home_goals"],
            }
        )
        rows.append(
            {
                "match_id": match["match_id"],
                "is_home": 0,
                "team_for": af,
                "team_against": aa,
                "opp_for": hf,
                "opp_against": ha,
                "team": index[away],
                "opp": index[home],
                "goals": match["away_goals"],
            }
        )
        scored[home].append(match["home_goals"])
        conceded[home].append(match["away_goals"])
        scored[away].append(match["away_goals"])
        conceded[away].append(match["home_goals"])
    return pl.DataFrame(rows)


class Challenger:
    def __init__(self, config: ChallengerConfig, teams: list[str]) -> None:
        self.config = config
        self.teams = teams
        self.booster: lgb.Booster | None = None
        self.params: dict[str, object] = {
            "objective": "poisson",
            "learning_rate": config.learning_rate,
            "num_leaves": config.num_leaves,
            "min_data_in_leaf": config.min_child_samples,
            "seed": config.seed,
            "deterministic": True,
            "force_row_wise": True,
            "num_threads": 1,
            "verbose": -1,
        }

    def _matrix(self, rows: pl.DataFrame) -> NDArray[np.float64]:
        return rows.select(FEATURES).to_numpy().astype(np.float64)

    def fit(self, rows: pl.DataFrame) -> "Challenger":
        dataset = lgb.Dataset(
            self._matrix(rows),
            label=rows["goals"].to_numpy(),
            feature_name=list(FEATURES),
            categorical_feature=list(CATEGORICAL),
            free_raw_data=False,
        )
        self.booster = lgb.train(self.params, dataset, num_boost_round=self.config.n_estimators)
        return self

    def predict(self, rows: pl.DataFrame) -> NDArray[np.float64]:
        if self.booster is None:
            raise RuntimeError("fit the challenger before predicting")
        return np.asarray(self.booster.predict(self._matrix(rows)), dtype=np.float64)

    def pair_rates(self, history: pl.DataFrame) -> dict[tuple[str, str], tuple[float, float]]:
        """Rates for every ordered pair, using each team's current form."""
        window = self.config.window
        recent: dict[str, tuple[float, float]] = {}
        ordered = history.sort(["kickoff", "match_id"])
        for team in self.teams:
            home_part = ordered.filter(pl.col("home_id") == team).select(
                pl.col("kickoff"), pl.col("home_goals").alias("f"), pl.col("away_goals").alias("a")
            )
            away_part = ordered.filter(pl.col("away_id") == team).select(
                pl.col("kickoff"), pl.col("away_goals").alias("f"), pl.col("home_goals").alias("a")
            )
            last = pl.concat([home_part, away_part]).sort("kickoff").tail(window)
            recent[team] = (float(last["f"].mean()), float(last["a"].mean()))  # type: ignore[arg-type]
        index = {team: i for i, team in enumerate(self.teams)}
        rows = []
        pairs = [(h, a) for h in self.teams for a in self.teams if h != a]
        for home, away in pairs:
            (hf, ha), (af, aa) = recent[home], recent[away]
            rows.append(
                {
                    "is_home": 1,
                    "team_for": hf,
                    "team_against": ha,
                    "opp_for": af,
                    "opp_against": aa,
                    "team": index[home],
                    "opp": index[away],
                }
            )
            rows.append(
                {
                    "is_home": 0,
                    "team_for": af,
                    "team_against": aa,
                    "opp_for": hf,
                    "opp_against": ha,
                    "team": index[away],
                    "opp": index[home],
                }
            )
        predictions = self.predict(pl.DataFrame(rows))
        return {
            pair: (float(predictions[2 * k]), float(predictions[2 * k + 1]))
            for k, pair in enumerate(pairs)
        }
