"""In-memory publisher for tests and dry runs."""

from dataclasses import dataclass, field

from feed_simulator.domain.events import MatchEvent
from feed_simulator.ports import PublishReport


@dataclass
class InMemoryPublisher:
    published: list[tuple[MatchEvent, int]] = field(default_factory=list)

    def publish(self, event: MatchEvent, occurred_at_ns: int) -> None:
        self.published.append((event, occurred_at_ns))

    def flush(self, timeout_seconds: float) -> PublishReport:
        return PublishReport(delivered=len(self.published), failed=0, pending=0)
