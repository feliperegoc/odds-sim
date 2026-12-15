"""Runs many simulated matches concurrently at a chosen speed and publishes events."""

import heapq
import uuid
from collections import Counter, deque
from dataclasses import dataclass, field
from typing import Final

from feed_simulator.domain.events import EventType, MatchEvent
from feed_simulator.domain.models import League, MatchRules, Team
from feed_simulator.domain.rng import Rng
from feed_simulator.domain.simulator import MatchSimulator
from feed_simulator.ports import Clock, EventPublisher, PublishReport

MATCH_ID_NAMESPACE: Final = uuid.UUID("0b9f3a8e-2f61-4a51-8f6a-9c3d1e5b7a24")
NS_PER_SECOND: Final = 1_000_000_000
# Match-clock seconds simulated ahead of the publishing schedule.
DEFAULT_LOOKAHEAD_SECONDS: Final = 120
# Simulate ahead only when the next due event is at least this far away.
IDLE_THRESHOLD_NS: Final = 2_000_000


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


class _MatchStream:
    """Events of one match, simulated minute block by minute block into a buffer."""

    __slots__ = ("_blocks", "_buffer", "exhausted", "simulated_until")

    def __init__(self, fixture: Fixture, rules: MatchRules) -> None:
        simulator = MatchSimulator(
            fixture.match_id, fixture.home, fixture.away, rules, Rng(fixture.seed)
        )
        self._blocks = simulator.play()
        self._buffer: deque[MatchEvent] = deque()
        self.exhausted = False
        self.simulated_until = -1  # last simulated minute

    def simulate_next_block(self) -> bool:
        block = next(self._blocks, None)
        if block is None:
            self.exhausted = True
            return False
        self.simulated_until = block.minute
        self._buffer.extend(block.events)
        return True

    def pop(self) -> MatchEvent | None:
        while not self._buffer and not self.exhausted:
            self.simulate_next_block()
        return self._buffer.popleft() if self._buffer else None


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
    lookahead_seconds: int = DEFAULT_LOOKAHEAD_SECONDS,
    pre_match_seconds: float = 0.0,
) -> RunStats:
    """Plays every fixture concurrently.

    With speed > 0, an event at match clock c is published at start + c / speed seconds.
    With speed == 0, events are published as fast as possible.
    With pre_match_seconds > 0 (and speed > 0), lineups go out at start and every other
    event pre_match_seconds later, so the engine prices the match before the kick-off
    (ADR 0012).
    """
    stats = RunStats(matches=len(fixtures))

    def record(event: MatchEvent) -> None:
        stats.events += 1
        stats.events_by_type[event.type] += 1
        if event.type is EventType.FULL_TIME:
            stats.completed += 1
            stats.home_goals += event.home_score
            stats.away_goals += event.away_score
        elif event.type is EventType.ABANDONED:
            stats.abandoned += 1

    # Simulate the opening window of every match before the clock starts.
    streams = [_MatchStream(fixture, rules) for fixture in fixtures]
    for stream in streams:
        while not stream.exhausted and stream.simulated_until * 60 < lookahead_seconds:
            stream.simulate_next_block()
    start_ns = clock.now_ns()
    pre_match_ns = int(pre_match_seconds * NS_PER_SECOND) if speed > 0 else 0
    kick_off_ns = start_ns + pre_match_ns

    def due_ns_of(event: MatchEvent) -> int:
        if speed <= 0:
            return start_ns
        if event.type is EventType.LINEUP_ANNOUNCED:
            return start_ns
        return kick_off_ns + int(event.clock_seconds * NS_PER_SECOND / speed)

    # One scheduler for every match: a priority queue ordered by due time holds the next
    # event of each match, so a burst due at the same instant (all kick-offs, all half
    # times) goes out in one pass.
    queue: list[tuple[int, int, int, MatchEvent]] = []

    def schedule_next(index: int) -> None:
        event = streams[index].pop()
        if event is not None:
            heapq.heappush(queue, (due_ns_of(event), index, event.sequence, event))

    for index in range(len(streams)):
        schedule_next(index)

    # Simulation runs ahead of the schedule, only while nothing is due soon, so bursts pay
    # for publishing and not for simulating. Events do not depend on when they are
    # simulated: each match has its own random stream.
    ahead = [(s.simulated_until, i) for i, s in enumerate(streams) if not s.exhausted]
    heapq.heapify(ahead)

    def simulate_ahead_while_idle() -> None:
        while ahead and queue:
            now_ns = clock.now_ns()
            if queue[0][0] - now_ns < IDLE_THRESHOLD_NS:
                return
            minute, index = ahead[0]
            match_clock = max(0, now_ns - kick_off_ns) * speed / NS_PER_SECOND
            if minute * 60 >= match_clock + lookahead_seconds:
                return
            heapq.heappop(ahead)
            stream = streams[index]
            if stream.simulate_next_block():
                heapq.heappush(ahead, (stream.simulated_until, index))

    while queue:
        if speed > 0:
            simulate_ahead_while_idle()
            await clock.sleep_until_ns(queue[0][0])
        now_ns = clock.now_ns()
        while queue and queue[0][0] <= now_ns:
            due_ns, index, _, event = heapq.heappop(queue)
            if speed > 0:
                publisher.publish(event, due_ns)
                stats.schedule_lag_ms.append((clock.now_ns() - due_ns) / 1e6)
            else:
                publisher.publish(event, clock.now_ns())
            record(event)
            schedule_next(index)

    stats.delivery = publisher.flush(flush_timeout_seconds)
    stats.wall_seconds = (clock.now_ns() - start_ns) / NS_PER_SECOND
    return stats
