"""Synthetic match history for training: whole seasons simulated with the feed simulator.

Each season is a double round robin (every pair meets home and away) played one round per
week. Results go to the data lake as Parquet: ``s3://<bucket>/matches/history=<id>/matches.parquet``.

Because the simulator's team strengths are known, models trained on this history can be
checked against the truth, which real data would never allow.
"""

import argparse
import io
import logging
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import date, timedelta
from pathlib import Path
from typing import Any

import polars as pl

from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from feed_simulator.domain.events import EventType, Side
from feed_simulator.domain.models import League, Team
from feed_simulator.domain.rng import Rng
from feed_simulator.domain.simulator import MatchSimulator
from infra_tools import InfraSettings
from infra_tools.storage import ensure_buckets, s3_client

logger = logging.getLogger(__name__)

SCHEMA: dict[str, Any] = {
    "match_id": pl.String,
    "season": pl.Int32,
    "round": pl.Int32,
    "kickoff": pl.Date,
    "home_id": pl.String,
    "away_id": pl.String,
    "home_goals": pl.Int32,
    "away_goals": pl.Int32,
    "home_reds": pl.Int32,
    "away_reds": pl.Int32,
    "completed": pl.Boolean,
    "home_scorers": pl.List(pl.String),
    "away_scorers": pl.List(pl.String),
    "home_lineup": pl.List(pl.String),
    "away_lineup": pl.List(pl.String),
}


@dataclass(frozen=True, slots=True)
class HistorySpec:
    seasons: int = 25
    seed: int = 2024
    first_kickoff: date = date(2001, 8, 4)
    history_id: str = "synthetic-v1"


def round_robin(teams: Sequence[Team]) -> list[list[tuple[Team, Team]]]:
    """Double round robin by the circle method: 2 * (n - 1) rounds, each team once a round."""
    if len(teams) % 2:
        raise ValueError("needs an even number of teams")
    order = list(teams)
    half = len(order) // 2
    first_leg: list[list[tuple[Team, Team]]] = []
    for r in range(len(order) - 1):
        pairs = [(order[i], order[-1 - i]) for i in range(half)]
        # Alternate home and away for the fixed team so nobody plays home every week.
        first_leg.append([(a, b) if (r + i) % 2 == 0 else (b, a) for i, (a, b) in enumerate(pairs)])
        order = [order[0], order[-1], *order[1:-1]]
    second_leg = [[(away, home) for home, away in matches] for matches in first_leg]
    return first_leg + second_leg


def _players_on_pitch(events: Sequence[Any], side: Side) -> list[str]:
    played: list[str] = []
    for event in events:
        if event.side is not side:
            continue
        if event.type is EventType.LINEUP_ANNOUNCED:
            played.extend(event.lineup_player_ids)
        elif event.type is EventType.SUBSTITUTION:
            played.append(event.player_id)
    return played


def simulate_history(league: League, spec: HistorySpec) -> pl.DataFrame:
    rows: list[dict[str, Any]] = []
    schedule = round_robin(league.teams)
    for season in range(spec.seasons):
        season_start = spec.first_kickoff + timedelta(weeks=52 * season)
        for round_index, fixtures in enumerate(schedule):
            kickoff = season_start + timedelta(weeks=round_index)
            for slot, (home, away) in enumerate(fixtures):
                match_id = f"{spec.history_id}-s{season:02d}-r{round_index:02d}-m{slot:02d}"
                events = MatchSimulator(
                    match_id, home, away, league.rules, Rng(f"history:{spec.seed}:{match_id}")
                ).run()
                last = events[-1]
                goals = {Side.HOME: [], Side.AWAY: []}  # type: dict[Side, list[str]]
                for event in events:
                    if event.type is EventType.GOAL and event.side is not None:
                        goals[event.side].append(event.player_id)
                    if event.type is EventType.VAR_REVIEW_ENDED and event.var_overturned:
                        assert event.side is not None
                        goals[event.side].pop()
                rows.append(
                    {
                        "match_id": match_id,
                        "season": season,
                        "round": round_index,
                        "kickoff": kickoff,
                        "home_id": home.id,
                        "away_id": away.id,
                        "home_goals": last.home_score,
                        "away_goals": last.away_score,
                        "home_reds": sum(
                            e.type is EventType.RED_CARD and e.side is Side.HOME for e in events
                        ),
                        "away_reds": sum(
                            e.type is EventType.RED_CARD and e.side is Side.AWAY for e in events
                        ),
                        "completed": last.type is EventType.FULL_TIME,
                        "home_scorers": goals[Side.HOME],
                        "away_scorers": goals[Side.AWAY],
                        "home_lineup": _players_on_pitch(events, Side.HOME),
                        "away_lineup": _players_on_pitch(events, Side.AWAY),
                    }
                )
    return pl.DataFrame(rows, schema=SCHEMA)


def object_key(history_id: str) -> str:
    return f"matches/history={history_id}/matches.parquet"


def write_to_lake(frame: pl.DataFrame, history_id: str, settings: InfraSettings) -> str:
    """Uploads the history as Parquet and returns its s3:// URI."""
    client = s3_client(settings)
    ensure_buckets(settings, client)
    bucket = settings.bucket_names[0]
    buffer = io.BytesIO()
    frame.write_parquet(buffer, compression="zstd")
    client.put_object(Bucket=bucket, Key=object_key(history_id), Body=buffer.getvalue())
    return f"s3://{bucket}/{object_key(history_id)}"


def read_from_lake(history_id: str, settings: InfraSettings) -> pl.DataFrame:
    client = s3_client(settings)
    bucket = settings.bucket_names[0]
    body = client.get_object(Bucket=bucket, Key=object_key(history_id))["Body"].read()
    return pl.read_parquet(io.BytesIO(body))


def main(argv: Sequence[str] | None = None) -> int:
    logging.basicConfig(level=logging.INFO, format="%(message)s")
    defaults = HistorySpec()  # slots dataclass: read defaults from an instance, not the class
    parser = argparse.ArgumentParser(prog="odds-history", description=__doc__)
    parser.add_argument("--seasons", type=int, default=defaults.seasons)
    parser.add_argument("--seed", type=int, default=defaults.seed)
    parser.add_argument("--history-id", default=defaults.history_id)
    parser.add_argument("--league", type=Path, default=DEFAULT_LEAGUE_PATH)
    args = parser.parse_args(argv)
    spec = HistorySpec(seasons=args.seasons, seed=args.seed, history_id=args.history_id)
    frame = simulate_history(load_league(args.league), spec)
    uri = write_to_lake(frame, spec.history_id, InfraSettings())
    completed = frame.filter(pl.col("completed")).height
    logger.info("wrote %d matches (%d completed) to %s", frame.height, completed, uri)
    return 0
