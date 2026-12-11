"""Training logic on an in-memory history: split, comparison, champion table, messages."""

import numpy as np
import polars as pl
import pytest

from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from odds_quant.evaluation import Comparison
from odds_quant.history import HistorySpec, simulate_history
from odds_quant.training import (
    CHALLENGER,
    CHAMPION,
    EvaluationReport,
    TrainingConfig,
    champion_table,
    evaluate,
    split,
    to_json,
    to_proto,
)
from oddsim.v1 import model_parameters_pb2


@pytest.fixture(scope="module")
def history() -> pl.DataFrame:
    return simulate_history(load_league(DEFAULT_LEAGUE_PATH), HistorySpec(seasons=8, seed=5))


def test_split_is_by_time(history: pl.DataFrame) -> None:
    train, test = split(history, 2)
    assert train["season"].max() < test["season"].min()  # type: ignore[operator]
    assert set(test["season"].unique()) == {6, 7}
    with pytest.raises(ValueError, match="too short"):
        split(history, 8)


def test_evaluation_scores_both_models(history: pl.DataFrame) -> None:
    report = evaluate(history, TrainingConfig(test_seasons=2, bootstrap_resamples=200))
    assert report.train_matches + report.test_matches == history.filter(pl.col("completed")).height
    for scores in (report.champion, report.challenger):
        assert 0 < scores.rps_1x2 < 0.5
        assert 0.8 < scores.log_loss_1x2 < 1.3
    assert report.winner in {CHAMPION, CHALLENGER}
    assert set(report.metrics()) >= {"dixon-coles.rps_1x2", "lightgbm.rps_1x2", "rps_difference"}


def test_winner_follows_the_promotion_rule(history: pl.DataFrame) -> None:
    report = evaluate(history, TrainingConfig(test_seasons=2, bootstrap_resamples=200))
    better = EvaluationReport(
        report.champion, report.challenger, Comparison(-0.01, -0.02, -0.001), 1, 1
    )
    unclear = EvaluationReport(
        report.champion, report.challenger, Comparison(-0.01, -0.02, 0.001), 1, 1
    )
    assert better.winner == CHALLENGER
    assert unclear.winner == CHAMPION


@pytest.mark.parametrize("winner", [CHAMPION, CHALLENGER])
def test_champion_table_covers_every_ordered_pair(history: pl.DataFrame, winner: str) -> None:
    table = champion_table(history, winner, TrainingConfig())
    assert table.algorithm == winner
    assert len(table.pairs) == 20 * 19
    assert all(0.1 < h < 5 and 0.1 < a < 5 for h, a in table.pairs.values())


def test_messages_round_trip(history: pl.DataFrame) -> None:
    table = champion_table(history, CHAMPION, TrainingConfig())
    message = to_proto(
        table, model_name="m", version="3", run_id="r", history_id="h", metrics={"rps_1x2": 0.21}
    )
    decoded = model_parameters_pb2.ModelParameters.FromString(message.SerializeToString())
    assert decoded == message and len(decoded.pairs) == 380
    document = to_json(decoded)
    assert document["version"] == "3" and document["algorithm"] == CHAMPION
    assert len(document["pairs"]) == 380
    first = decoded.pairs[0]
    assert table.pairs[(first.home_team_id, first.away_team_id)] == (
        first.home_rate,
        first.away_rate,
    )


def test_oracle_scores_use_the_true_rates(history: pl.DataFrame) -> None:
    from feed_simulator.app.config import DEFAULT_LEAGUE_PATH

    config = TrainingConfig(
        test_seasons=2, bootstrap_resamples=200, oracle_league=DEFAULT_LEAGUE_PATH
    )
    report = evaluate(history, config)
    assert report.oracle is not None
    assert "oracle.rps_1x2" in report.metrics()
    assert 0 < report.oracle.rps_1x2 < 0.5


def test_player_shares_favour_forwards(history: pl.DataFrame) -> None:
    from odds_quant.training import player_shares

    shares = player_shares(history, min_appearances=20)
    assert shares and all(0 <= s.share <= 1 for s in shares)
    by_number = {}
    for s in shares:
        by_number.setdefault(int(s.player_id.rsplit("-", 1)[1]), []).append(s.share)
    forwards = np.mean(by_number[9] + by_number[11])  # starting forwards in the squad template
    defenders = np.mean(by_number[2] + by_number[3])
    goalkeepers = by_number.get(1, [0.0])
    assert forwards > 2 * defenders and max(goalkeepers) == 0
    table = champion_table(history, CHAMPION, TrainingConfig())
    message = to_proto(table, model_name="m", version="1", run_id="r", history_id="h", metrics={})
    assert len(message.player_shares) == len(table.players) > 0
