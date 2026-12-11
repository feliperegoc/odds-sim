"""Publishes match events to Kafka/Redpanda as `oddsim.v1.MatchEvent` Protobuf."""

import time
from collections.abc import Mapping
from typing import Any, Final

from confluent_kafka import KafkaError, Message, Producer
from google.protobuf.timestamp_pb2 import Timestamp

from feed_simulator.domain.events import EventType, MatchEvent, Side
from feed_simulator.ports import PublishReport
from oddsim.v1 import common_pb2, match_event_pb2, simulator_heartbeat_pb2

CREATED_AT_HEADER: Final = "x-created-at-ns"
SCHEMA_HEADER: Final = "x-proto-type"
SCHEMA_NAME: Final = "oddsim.v1.MatchEvent"
HEARTBEAT_TOPIC: Final = "simulator.heartbeat"

_EVENT_TYPES: Mapping[EventType, int] = {
    event_type: match_event_pb2.MatchEventType.Value(f"MATCH_EVENT_TYPE_{event_type.value}")
    for event_type in EventType
}
_SIDES: Mapping[Side | None, int] = {
    None: common_pb2.TEAM_UNSPECIFIED,
    Side.HOME: common_pb2.TEAM_HOME,
    Side.AWAY: common_pb2.TEAM_AWAY,
}


def to_proto(event: MatchEvent, occurred_at_ns: int) -> match_event_pb2.MatchEvent:
    """Maps a domain event to its wire representation."""
    occurred_at = Timestamp()
    occurred_at.FromNanoseconds(occurred_at_ns)
    return match_event_pb2.MatchEvent(
        event_id=event.event_id,
        match_id=event.match_id,
        sequence=event.sequence,
        type=_EVENT_TYPES[event.type],  # type: ignore[arg-type]
        team=_SIDES[event.side],  # type: ignore[arg-type]
        player_id=event.player_id,
        match_clock_seconds=event.clock_seconds,
        home_score=event.home_score,
        away_score=event.away_score,
        occurred_at=occurred_at,
        replaced_player_id=event.replaced_player_id,
        lineup_player_ids=list(event.lineup_player_ids),
        var_overturned=event.var_overturned,
        home_team_id=event.home_team_id,
        away_team_id=event.away_team_id,
    )


class KafkaEventPublisher:
    """Asynchronous, idempotent producer keyed by match_id."""

    def __init__(
        self,
        bootstrap_servers: str,
        topic: str,
        extra_config: Mapping[str, Any],
        run_id: str = "feed-simulator",
    ) -> None:
        self._topic = topic
        self._producer = Producer(
            {
                "bootstrap.servers": bootstrap_servers,
                "enable.idempotence": True,
                "acks": "all",
                **extra_config,
            }
        )
        self._delivered = 0
        self._failed = 0
        self._produced = 0
        self.last_error: KafkaError | None = None
        self._warm_up(run_id)

    def _warm_up(self, run_id: str) -> None:
        """Gets the connection, topic metadata and idempotent producer id ready.

        Without this, the first events wait ~0.5 s in the local queue for the producer id,
        after their creation time was stamped, and inflate the measured latency.
        """
        self._producer.list_topics(self._topic, timeout=10)
        sent_at = Timestamp()
        sent_at.GetCurrentTime()
        heartbeat = simulator_heartbeat_pb2.SimulatorHeartbeat(run_id=run_id, sent_at=sent_at)
        self._producer.produce(
            HEARTBEAT_TOPIC, key=run_id.encode(), value=heartbeat.SerializeToString()
        )
        if self._producer.flush(10) != 0:
            raise RuntimeError("Kafka producer did not acknowledge the warm-up heartbeat in 10 s")

    def publish(self, event: MatchEvent, occurred_at_ns: int) -> None:
        payload = to_proto(event, occurred_at_ns).SerializeToString()
        headers: dict[str, str | bytes | None] = {
            CREATED_AT_HEADER: str(time.time_ns()).encode(),
            SCHEMA_HEADER: SCHEMA_NAME.encode(),
        }
        while True:
            try:
                self._producer.produce(
                    self._topic,
                    key=event.match_id.encode(),
                    value=payload,
                    headers=headers,
                    on_delivery=self._on_delivery,
                )
                break
            except BufferError:
                # Local queue full: serve delivery callbacks to make room, then retry.
                self._producer.poll(0.05)
        self._produced += 1
        self._producer.poll(0)

    def flush(self, timeout_seconds: float) -> PublishReport:
        pending = self._producer.flush(timeout_seconds)
        return PublishReport(delivered=self._delivered, failed=self._failed, pending=pending)

    @property
    def produced(self) -> int:
        return self._produced

    def _on_delivery(self, error: KafkaError | None, _message: Message) -> None:
        if error is None:
            self._delivered += 1
        else:
            self._failed += 1
            self.last_error = error
