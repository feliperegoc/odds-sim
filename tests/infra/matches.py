"""Helpers shared by the integration tests that play scripted matches through the engine."""

import json
import time
import urllib.request

from confluent_kafka import Consumer, Producer, TopicPartition
from google.protobuf.timestamp_pb2 import Timestamp

from feed_simulator.adapters.kafka import KafkaEventPublisher
from feed_simulator.domain.events import EventType, MatchEvent, Side
from infra_tools import InfraSettings
from oddsim.v1 import market_status_pb2

EVENTS, PRICES, CONTROL = "match.events", "prices.updates", "markets.control"
ENGINE = "http://localhost:9100"
HOME = tuple(f"lagoa-funda-{n:02d}" for n in (1, 2, 3, 4, 5, 6, 8, 10, 7, 9, 11))
AWAY = tuple(f"estrela-polar-{n:02d}" for n in (1, 2, 3, 4, 5, 6, 8, 10, 7, 9, 11))


def engine_ready(timeout: float = 60) -> dict:  # type: ignore[type-arg]
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(f"{ENGINE}/health", timeout=2) as r:
                health = json.load(r)
            if health.get("model_version"):
                return health  # type: ignore[no-any-return]
        except OSError:
            pass
        time.sleep(0.5)
    raise AssertionError("engine not ready with a model (run make train)")


def topic_ends(settings: InfraSettings, topic: str) -> dict[int, int]:
    c = Consumer({"bootstrap.servers": settings.kafka_bootstrap_servers, "group.id": "probe"})
    ends = {
        p: c.get_watermark_offsets(TopicPartition(topic, p), timeout=10)[1]
        for p in range(settings.topic_partitions)
    }
    c.close()
    return ends


def match_event(match_id: str, seq: int, kind: EventType, side: Side | None, clock: int,
           score: tuple[int, int], **extra: object) -> MatchEvent:  # fmt: skip
    return MatchEvent(
        event_id=f"{match_id}-{seq}", match_id=match_id, sequence=seq, type=kind,
        clock_seconds=clock, home_score=score[0], away_score=score[1], side=side,
        home_team_id="lagoa-funda", away_team_id="estrela-polar", **extra,  # type: ignore[arg-type]
    )  # fmt: skip


def start_match(publisher: KafkaEventPublisher, match_id: str) -> None:
    for e in (
        match_event(
            match_id, 1, EventType.LINEUP_ANNOUNCED, Side.HOME, 0, (0, 0), lineup_player_ids=HOME
        ),
        match_event(
            match_id, 2, EventType.LINEUP_ANNOUNCED, Side.AWAY, 0, (0, 0), lineup_player_ids=AWAY
        ),
        match_event(match_id, 3, EventType.KICK_OFF, None, 0, (0, 0)),
    ):
        publisher.publish(e, time.time_ns())
    publisher.flush(10)


def trader_command(settings: InfraSettings, match_id: str, state: int) -> None:
    stamp = Timestamp()
    stamp.GetCurrentTime()
    command = market_status_pb2.MarketStatus(
        match_id=match_id, state=state, reason=market_status_pb2.MARKET_STATUS_REASON_MANUAL,
        changed_at=stamp, origin="trading-console",
    )  # fmt: skip
    p = Producer({"bootstrap.servers": settings.kafka_bootstrap_servers, "linger.ms": 0})
    p.produce(CONTROL, key=match_id.encode(), value=command.SerializeToString())
    p.flush(10)
