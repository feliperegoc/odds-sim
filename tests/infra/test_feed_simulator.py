"""500 matches at 50x through Redpanda: no message lost, duplicated or reordered.

The generator's schedule lag is a performance figure, not a correctness one: on a shared CI
runner its p99 swings between ~16 and ~73 ms with the same code. It is measured by
`make bench-latency` (the simulator section of docs/benchmarks/*.json) and proven on the
benchmark VM (roadmap step 12.5), not asserted here."""

import asyncio
import time
import uuid
from collections import defaultdict

from confluent_kafka import Consumer, TopicPartition

from feed_simulator.adapters.clock import SystemClock
from feed_simulator.adapters.kafka import CREATED_AT_HEADER, KafkaEventPublisher
from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from feed_simulator.app.runner import plan_fixtures, run_matches
from infra_tools import InfraSettings
from oddsim.v1 import match_event_pb2

TOPIC = "match.events"
MATCHES = 500
SPEED = 50


def _watermarks(consumer: Consumer, partitions: int) -> dict[int, int]:
    return {
        p: consumer.get_watermark_offsets(TopicPartition(TOPIC, p), timeout=10)[1]
        for p in range(partitions)
    }


def test_500_matches_at_50x_lose_no_messages(settings: InfraSettings) -> None:
    consumer = Consumer(
        {
            "bootstrap.servers": settings.kafka_bootstrap_servers,
            "group.id": f"feed-test-{uuid.uuid4()}",
            "enable.auto.commit": False,
        }
    )
    start_offsets = _watermarks(consumer, settings.topic_partitions)

    league = load_league(DEFAULT_LEAGUE_PATH)
    run_id = f"integration-{uuid.uuid4()}"
    fixtures = plan_fixtures(league, MATCHES, seed=2026, run_id=run_id)
    publisher = KafkaEventPublisher(
        settings.kafka_bootstrap_servers, TOPIC, {"linger.ms": 5, "compression.type": "lz4"}
    )
    stats = asyncio.run(run_matches(fixtures, league.rules, publisher, SystemClock(), SPEED))

    assert stats.delivery is not None
    assert (stats.delivery.failed, stats.delivery.pending) == (0, 0)
    assert stats.delivery.delivered == stats.events

    end_offsets = _watermarks(consumer, settings.topic_partitions)
    consumer.assign([TopicPartition(TOPIC, p, o) for p, o in start_offsets.items()])
    remaining = sum(end_offsets[p] - start_offsets[p] for p in start_offsets)
    sequences: dict[str, list[int]] = defaultdict(list)
    partition_of: dict[str, int] = {}
    deadline = time.monotonic() + 60
    while remaining > 0 and time.monotonic() < deadline:
        for msg in consumer.consume(num_messages=5_000, timeout=1.0):
            assert msg.error() is None, msg.error()
            remaining -= 1
            event = match_event_pb2.MatchEvent.FromString(msg.value())
            assert msg.key() == event.match_id.encode()
            assert CREATED_AT_HEADER in dict(msg.headers() or [])
            sequences[event.match_id].append(event.sequence)
            assert partition_of.setdefault(event.match_id, msg.partition()) == msg.partition()
    consumer.close()
    assert remaining == 0, f"{remaining} messages not consumed"

    expected_ids = {f.match_id for f in fixtures}
    ours = {m: s for m, s in sequences.items() if m in expected_ids}
    assert set(ours) == expected_ids
    assert sum(len(s) for s in ours.values()) == stats.events
    for match_id, seqs in ours.items():
        assert seqs == list(range(1, len(seqs) + 1)), f"gap/duplicate/reorder in {match_id}"


def test_first_event_of_a_new_publisher_is_not_delayed(settings: InfraSettings) -> None:
    """An idempotent producer waits for a producer id before its first send; the publisher
    must warm up before events are stamped, or the first burst carries ~0.5 s of latency."""
    from feed_simulator.domain.events import EventType, MatchEvent

    publisher = KafkaEventPublisher(settings.kafka_bootstrap_servers, TOPIC, {"linger.ms": 0})
    event = MatchEvent("e-1", f"warmup-test-{uuid.uuid4()}", 1, EventType.KICK_OFF, 0, 0, 0)
    started = time.perf_counter()
    publisher.publish(event, time.time_ns())
    report = publisher.flush(10)
    elapsed_ms = (time.perf_counter() - started) * 1000
    assert report.delivered == 1
    assert elapsed_ms < 100, f"first event took {elapsed_ms:.0f} ms to be acknowledged"
