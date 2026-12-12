"""Live control through Redpanda: goal → SUSPENDED → reprice → OPEN, and recovery after the
engine is killed mid-match (profile `engine`; needs a trained model)."""

import json
import time
import urllib.request
import uuid

from confluent_kafka import Consumer, TopicPartition

from feed_simulator.adapters.kafka import KafkaEventPublisher
from feed_simulator.domain.events import EventType, Side
from infra_tools import InfraSettings
from oddsim.v1 import common_pb2, engine_checkpoint_pb2, market_status_pb2, price_update_pb2
from tests.infra.conftest import run_compose
from tests.infra.matches import (
    CONTROL,
    ENGINE,
    EVENTS,
    PRICES,
    engine_ready,
    match_event,
    start_match,
    topic_ends,
    trader_command,
)

CHECKPOINTS = "engine.checkpoints"


def _stats() -> dict:  # type: ignore[type-arg]
    with urllib.request.urlopen(f"{ENGINE}/stats", timeout=5) as r:
        return json.load(r)  # type: ignore[no-any-return]


def _read(settings: InfraSettings, topic: str, start: dict[int, int], match_id: str,
          parse: type, wait_s: float) -> list:  # type: ignore[type-arg]  # fmt: skip
    c = Consumer({"bootstrap.servers": settings.kafka_bootstrap_servers,
                  "group.id": f"live-{uuid.uuid4()}", "enable.auto.commit": False})  # fmt: skip
    c.assign([TopicPartition(topic, p, o) for p, o in start.items()])
    found = []
    deadline = time.monotonic() + wait_s
    while time.monotonic() < deadline:
        for msg in c.consume(num_messages=500, timeout=0.3):
            if msg.error() is None and msg.key() == match_id.encode():
                found.append(parse.FromString(msg.value()))  # type: ignore[attr-defined]
    c.close()
    return found


def _wait_for_checkpointed_trader_hold(settings: InfraSettings, start: dict[int, int],
                                       match_id: str, timeout: float = 20) -> None:  # fmt: skip
    """Waits until a checkpoint written after `start` holds the match under a trader hold.

    Replaces a fixed 2.5 s sleep that assumed the checkpoint was written by then; waiting for
    the condition keeps the test deterministic on a loaded host (ocorrência 22)."""
    c = Consumer({"bootstrap.servers": settings.kafka_bootstrap_servers,
                  "group.id": f"live-{uuid.uuid4()}", "enable.auto.commit": False})  # fmt: skip
    c.assign([TopicPartition(CHECKPOINTS, p, o) for p, o in start.items()])
    deadline = time.monotonic() + timeout
    try:
        while time.monotonic() < deadline:
            for msg in c.consume(num_messages=100, timeout=0.3):
                if msg.error() is not None:
                    continue
                checkpoint = engine_checkpoint_pb2.EngineCheckpoint.FromString(msg.value() or b"")
                if any(m.match_id == match_id and m.manual_hold for m in checkpoint.matches):
                    return
    finally:
        c.close()
    raise AssertionError(f"no checkpoint with the trader hold of {match_id} in {timeout} s")


def _home_odds(update: price_update_pb2.PriceUpdate) -> float:
    return next(
        p.odds for p in update.prices
        if p.market.market_type == common_pb2.MARKET_TYPE_MATCH_RESULT and p.selection_id == "HOME"
    )  # fmt: skip


def test_goal_suspends_reprices_and_reopens(settings: InfraSettings, compose: list[str]) -> None:
    run_compose(compose, "--profile", "engine", "up", "-d", "--wait", "pricing-engine", timeout=900)
    engine_ready()
    match_id = str(uuid.uuid4())
    prices0, control0 = topic_ends(settings, PRICES), topic_ends(settings, CONTROL)
    publisher = KafkaEventPublisher(settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0})
    start_match(publisher, match_id)
    publisher.publish(match_event(match_id, 4, EventType.GOAL, Side.HOME, 600, (1, 0),
                             player_id="lagoa-funda-09"), time.time_ns())  # fmt: skip
    publisher.flush(10)

    updates = _read(settings, PRICES, prices0, match_id, price_update_pb2.PriceUpdate, 3)
    commands = _read(settings, CONTROL, control0, match_id, market_status_pb2.MarketStatus, 0.5)
    ours = [c for c in commands if c.origin == "pricing-engine"]
    assert [(c.state, c.reason) for c in ours] == [
        (common_pb2.MARKET_STATE_SUSPENDED, market_status_pb2.MARKET_STATUS_REASON_GOAL),
        (common_pb2.MARKET_STATE_OPEN, market_status_pb2.MARKET_STATUS_REASON_REPRICED),
    ]
    assert [c.sequence for c in ours] == [1, 2]
    # One ordered stream (ADR 0011, 3b): snapshot, SUSPENDED, repriced snapshot, OPEN.
    assert [u.sequence for u in updates] == [1, 2, 3, 4]
    assert updates[1].state_change.state == common_pb2.MARKET_STATE_SUSPENDED
    assert not updates[1].prices and updates[2].is_snapshot
    assert updates[3].state_change.state == common_pb2.MARKET_STATE_OPEN
    assert [u.state_change for u in (updates[1], updates[3])] == ours
    suspended_at = ours[0].changed_at.ToNanoseconds()
    repriced_at = updates[2].published_at.ToNanoseconds()
    reopened_at = ours[1].changed_at.ToNanoseconds()
    assert suspended_at <= repriced_at <= reopened_at, "suspend → reprice → reopen order"
    assert _home_odds(updates[2]) < _home_odds(updates[0])


def test_engine_recovers_its_state_after_being_killed(
    settings: InfraSettings, compose: list[str]
) -> None:
    run_compose(compose, "--profile", "engine", "up", "-d", "--wait", "pricing-engine", timeout=900)
    engine_ready()
    match_id = str(uuid.uuid4())
    prices0 = topic_ends(settings, PRICES)
    publisher = KafkaEventPublisher(settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0})
    start_match(publisher, match_id)
    publisher.publish(
        match_event(match_id, 4, EventType.GOAL, Side.HOME, 600, (1, 0)), time.time_ns()
    )
    publisher.flush(10)
    checkpoints0 = topic_ends(settings, CHECKPOINTS)
    trader_command(settings, match_id, common_pb2.MARKET_STATE_SUSPENDED)
    _wait_for_checkpointed_trader_hold(settings, checkpoints0, match_id)
    before = _read(settings, PRICES, prices0, match_id, price_update_pb2.PriceUpdate, 1)
    last_sequence = before[-1].sequence  # the SUSPENDED state update of the trader's hold
    last_prices = [u for u in before if u.prices][-1]

    run_compose(compose, "--profile", "engine", "kill", "pricing-engine")  # SIGKILL: no shutdown
    publisher.publish(
        match_event(match_id, 5, EventType.GOAL, Side.HOME, 1_800, (2, 0)), time.time_ns()
    )
    publisher.flush(10)
    mid = topic_ends(settings, PRICES)
    run_compose(compose, "--profile", "engine", "up", "-d", "--wait", "pricing-engine", timeout=300)
    engine_ready()
    assert _stats()["engine"]["restored_matches"] >= 1

    held = _read(settings, PRICES, mid, match_id, price_update_pb2.PriceUpdate, 2)
    assert held == [], "the trader's suspension must survive the restart"
    trader_command(settings, match_id, common_pb2.MARKET_STATE_OPEN)
    reopened = _read(settings, PRICES, mid, match_id, price_update_pb2.PriceUpdate, 3)
    assert [u.sequence for u in reopened] == [last_sequence + 1, last_sequence + 2]
    snapshot, opened = reopened
    assert snapshot.is_snapshot and opened.state_change.state == common_pb2.MARKET_STATE_OPEN
    # The goal published while the engine was down was replayed: 2-0 makes home far likelier.
    assert _home_odds(snapshot) < _home_odds(last_prices)
