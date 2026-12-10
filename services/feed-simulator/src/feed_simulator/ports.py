"""Interfaces the application needs from the outside world."""

from dataclasses import dataclass
from typing import Protocol

from feed_simulator.domain.events import MatchEvent


@dataclass(frozen=True, slots=True)
class PublishReport:
    """Delivery outcome after a flush."""

    delivered: int
    failed: int
    pending: int


class EventPublisher(Protocol):
    """Publishes match events to the feed."""

    def publish(self, event: MatchEvent, occurred_at_ns: int) -> None:
        """Hands one event over for asynchronous delivery."""
        ...

    def flush(self, timeout_seconds: float) -> PublishReport:
        """Waits for in-flight events and reports delivery totals so far."""
        ...


class Clock(Protocol):
    """Wall clock, injectable so the runner is testable without waiting."""

    def now_ns(self) -> int:
        """Current Unix time in nanoseconds."""
        ...

    async def sleep_until_ns(self, deadline_ns: int) -> None:
        """Suspends until the given Unix time (returns at once if it already passed)."""
        ...
