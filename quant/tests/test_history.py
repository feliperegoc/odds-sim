"""Synthetic history: schedule shape, data quality and the CLI defaults."""

from collections import Counter

import polars as pl
import pytest

from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from odds_quant import history
from odds_quant.history import HistorySpec, round_robin, simulate_history


@pytest.fixture(scope="module")
def league():  # type: ignore[no-untyped-def]
    return load_league(DEFAULT_LEAGUE_PATH)


def test_double_round_robin_shape(league) -> None:  # type: ignore[no-untyped-def]
    rounds = round_robin(league.teams)
    n = len(league.teams)
    assert len(rounds) == 2 * (n - 1)
    pairs = Counter((h.id, a.id) for matches in rounds for h, a in matches)
    assert len(pairs) == n * (n - 1) and set(pairs.values()) == {1}
    for matches in rounds:
        playing = [t.id for pair in matches for t in pair]
        assert len(playing) == len(set(playing)) == n
    home_games = Counter(h.id for matches in rounds for h, _ in matches)
    assert set(home_games.values()) == {n - 1}


def test_history_rows_are_consistent(league) -> None:  # type: ignore[no-untyped-def]
    frame = simulate_history(league, HistorySpec(seasons=1, seed=3))
    assert frame.height == 380
    assert frame["match_id"].n_unique() == 380
    done = frame.filter(pl.col("completed"))
    for row in done.iter_rows(named=True):
        assert len(row["home_scorers"]) == row["home_goals"]
        assert len(row["away_scorers"]) == row["away_goals"]
        assert set(row["home_scorers"]) <= set(row["home_lineup"])
    assert simulate_history(league, HistorySpec(seasons=1, seed=3)).equals(frame)


def test_cli_uses_spec_defaults(monkeypatch: pytest.MonkeyPatch) -> None:
    written: dict[str, object] = {}

    def fake_write(frame: pl.DataFrame, history_id: str, settings: object) -> str:
        written["history_id"] = history_id
        written["rows"] = frame.height
        return f"s3://test/{history_id}"

    monkeypatch.setattr(history, "write_to_lake", fake_write)
    assert history.main(["--seasons", "1"]) == 0
    assert written == {"history_id": HistorySpec().history_id, "rows": 380}
