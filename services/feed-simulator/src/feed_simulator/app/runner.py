"""Runs many simulated matches concurrently at a chosen speed and publishes events."""

import asyncio
import uuid
from collections import Counter
from dataclasses import dataclass, field
from typing import Final

from feed_simulator.domain.events import EventType, MatchEvent
from feed_simulator.domain.models import League, MatchRules, Team
from feed_simulator.domain.rng import Rng
from feed_simulator.domain.simulator import MatchSimulator
from feed_simulator.ports import Clock, EventPublisher, PublishReport

MATCH_ID_NAMESPACE: Final = uuid.UUID("0b9f3a8e-2f61-4a51-8f6a-9c3d1e5b7a24")
NS_PER_SECOND: Final = 1_000_000_000


@dataclass(frozen=True, slots=True)
class Fixture:
    match_id: str
    home: Team
    away: Team
    seed: str


@dataclass
class RunStats:
    matches: int = 0
    completed: int = 0
    abandoned: int = 0
    events: int = 0
    events_by_type: Counter[EventType] = field(default_factory=Counter)
    home_goals: int = 0
    away_goals: int = 0
    wall_seconds: float = 0.0
    schedule_lag_ms: list[float] = field(default_factory=list)
    delivery: PublishReport | None = None

    @property
    def events_per_second(self) -> float:
        return self.events / self.wall_seconds if self.wall_seconds > 0 else 0.0

    def lag_percentile(self, q: float) -> float:
        if not self.schedule_lag_ms:
            return 0.0
        ordered = sorted(self.schedule_lag_ms)
        return ordered[min(len(ordered) - 1, int(q * len(ordered)))]


def plan_fixtures(league: League, matches: int, seed: int, run_id: str) -> list[Fixture]:
    """Pairs teams deterministically from the seed; teams may play several matches at once.

    Match ids depend on run_id (so reruns don't collide downstream); the simulated events
    depend only on seed and match index.
    """
    rng = Rng(f"fixtures:{seed}")
    fixtures: list[Fixture] = []
    teams = list(league.teams)
    while len(fixtures) < matches:
        order = teams[:]
        for i in range(len(order) - 1, 0, -1):  # Fisher-Yates on our deterministic rng
            j = rng.integer(0, i)
            order[i], order[j] = order[j], order[i]
        for home, away in zip(order[::2], order[1::2], strict=False):
            if len(fixtures) == matches:
                break
            index = len(fixtures)
            fixtures.append(
                Fixture(
                    match_id=str(uuid.uuid5(MATCH_ID_NAMESPACE, f"{run_id}:{index}")),
                    home=home,
                    away=away,
                    seed=f"{seed}:{index}",
                )
            )
    return fixtures


async def run_matches(
    fixtures: list[Fixture],
    rules: MatchRules,
    publisher: EventPublisher,
    clock: Clock,
    speed: float,
    flush_timeout_seconds: float = 30.0,
) -> RunStats:
    """Plays every fixture concurrently.

    With speed > 0, an event at match clock c is published at start + c / speed seconds.
    With speed == 0, events are published as fast as possible.
    """
    stats = RunStats(matches=len(fixtures))
    start_ns = clock.now_ns()

    def record(event: MatchEvent) -> None:
        stats.events += 1
        stats.events_by_type[event.type] += 1
        if event.type is EventType.FULL_TIME:
            stats.completed += 1
            stats.home_goals += event.home_score
            stats.away_goals += event.away_score
        elif event.type is EventType.ABANDONED:
            stats.abandoned += 1

    async def play(fixture: Fixture) -> None:
        simulator = MatchSimulator(
            fixture.match_id, fixture.home, fixture.away, rules, Rng(fixture.seed)
        )
        for block in simulator.play():
            for event in block.events:
                if speed > 0:
                    due_ns = start_ns + int(event.clock_seconds * NS_PER_SECOND / speed)
                    await clock.sleep_until_ns(due_ns)
                    stats.schedule_lag_ms.append((clock.now_ns() - due_ns) / 1e6)
                else:
                    due_ns = clock.now_ns()
                publisher.publish(event, due_ns)
                record(event)
            if speed == 0:
                await asyncio.sleep(0)

    await asyncio.gather(*(play(fixture) for fixture in fixtures))
    stats.delivery = publisher.flush(flush_timeout_seconds)
    stats.wall_seconds = (clock.now_ns() - start_ns) / NS_PER_SECOND
    return stats
