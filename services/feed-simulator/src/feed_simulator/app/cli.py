"""Command line: `odds-sim --matches 100 --speed 10 --seed 42`."""

import argparse
import asyncio
import json
import logging
import sys
import uuid
from collections.abc import Sequence
from typing import Any

from pydantic import ValidationError

from feed_simulator.adapters.clock import SystemClock
from feed_simulator.adapters.kafka import KafkaEventPublisher
from feed_simulator.adapters.memory import InMemoryPublisher
from feed_simulator.app.config import SimulatorSettings, load_league
from feed_simulator.app.runner import RunStats, plan_fixtures, run_matches
from feed_simulator.ports import EventPublisher
from infra_tools import InfraSettings

logger = logging.getLogger("feed_simulator")


def parse_args(argv: Sequence[str] | None) -> dict[str, Any]:
    parser = argparse.ArgumentParser(prog="odds-sim", description="Fake football match feed.")
    parser.add_argument("--matches", type=int, help="simultaneous matches")
    parser.add_argument("--speed", type=float, help="1 to 100 (x real time); 0 = unthrottled")
    parser.add_argument("--seed", type=int, help="random seed (same seed, same matches)")
    parser.add_argument("--minutes", type=int, help="match duration in simulated minutes")
    parser.add_argument(
        "--pre-match-s", dest="pre_match_s", type=float,
        help="wall seconds between lineups and kick-off (pre-match prices)",
    )  # fmt: skip
    parser.add_argument("--league", dest="league_path", help="league YAML file")
    parser.add_argument("--run-id", help="identifier mixed into match ids")
    parser.add_argument("--topic", help="Kafka topic")
    parser.add_argument("--dry-run", action="store_true", default=None, help="do not publish")
    parser.add_argument("--json", action="store_true", help="print the summary as JSON")
    args = vars(parser.parse_args(argv))
    return {key: value for key, value in args.items() if value is not None}


def summary(stats: RunStats, settings: SimulatorSettings, run_id: str) -> dict[str, Any]:
    delivery = stats.delivery
    return {
        "run_id": run_id,
        "seed": settings.seed,
        "speed": settings.speed,
        "pre_match_s": settings.pre_match_s,
        "matches": stats.matches,
        "completed": stats.completed,
        "abandoned": stats.abandoned,
        "events": stats.events,
        "delivered": delivery.delivered if delivery else 0,
        "failed": delivery.failed if delivery else 0,
        "pending": delivery.pending if delivery else 0,
        "wall_seconds": round(stats.wall_seconds, 3),
        "events_per_second": round(stats.events_per_second, 1),
        "mean_home_goals": round(stats.home_goals / stats.completed, 3) if stats.completed else 0,
        "mean_away_goals": round(stats.away_goals / stats.completed, 3) if stats.completed else 0,
        "schedule_lag_ms": {
            "p50": round(stats.lag_percentile(0.50), 3),
            "p99": round(stats.lag_percentile(0.99), 3),
            "max": round(max(stats.schedule_lag_ms, default=0.0), 3),
        },
        "events_by_type": {k.value: v for k, v in sorted(stats.events_by_type.items())},
    }


def main(argv: Sequence[str] | None = None) -> int:
    logging.basicConfig(level=logging.INFO, format="%(message)s")
    args = parse_args(argv)
    as_json = args.pop("json", False)
    try:
        settings = SimulatorSettings(**args)
        league = load_league(settings.league_path, settings.minutes)
    except (ValidationError, ValueError, OSError) as error:
        print(f"invalid configuration: {error}", file=sys.stderr)
        return 2

    run_id = settings.run_id or str(uuid.uuid4())
    fixtures = plan_fixtures(league, settings.matches, settings.seed, run_id)
    publisher: EventPublisher
    if settings.dry_run:
        publisher = InMemoryPublisher()
    else:
        infra = InfraSettings()
        publisher = KafkaEventPublisher(
            infra.kafka_bootstrap_servers, settings.topic, settings.kafka_config(), run_id
        )

    logger.info(
        "simulating %d matches at %s (seed %d, run %s)",
        len(fixtures),
        f"{settings.speed:g}x" if settings.throttled else "max speed",
        settings.seed,
        run_id,
    )
    stats = asyncio.run(
        run_matches(
            fixtures, league.rules, publisher, SystemClock(), settings.speed,
            settings.flush_timeout_seconds, settings.lookahead_seconds, settings.pre_match_s,
        )
    )  # fmt: skip
    result = summary(stats, settings, run_id)
    if as_json:
        print(json.dumps(result, indent=2))
    else:
        for key, value in result.items():
            logger.info("%-18s %s", key, value)
    delivery = stats.delivery
    return 0 if delivery and delivery.failed == 0 and delivery.pending == 0 else 1
