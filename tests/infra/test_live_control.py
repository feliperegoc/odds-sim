"""Live control through Redpanda: goal → SUSPENDED → reprice → OPEN, and recovery after the
engine is killed mid-match (profile `engine`; needs a trained model)."""

import json
import time
import urllib.request
import uuid

from confluent_kafka import Consumer, Producer, TopicPartition
from google.protobuf.timestamp_pb2 import Timestamp

from feed_simulator.adapters.kafka import KafkaEventPublisher
from feed_simulator.domain.events import EventType, MatchEvent, Side
from infra_tools import InfraSettings
from oddsim.v1 import common_pb2, engine_checkpoint_pb2, market_status_pb2, price_update_pb2
from tests.infra.conftest import run_compose

EVENTS, PRICES, CONTROL = "match.events", "prices.updates", "markets.control"
ENGINE = "http://localhost:9100"
CHECKPOINTS = "engine.checkpoints"
HOME = tuple(f"lagoa-funda-{n:02d}" for n in (1, 2, 3, 4, 5, 6, 8, 10, 7, 9, 11))
AWAY = tuple(f"estrela-polar-{n:02d}" for n in (1, 2, 3, 4, 5, 6, 8, 10, 7, 9, 11))


def _engine_ready(timeout: float = 60) -> dict:  # type: ignore[type-arg]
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


def _stats() -> dict:  # type: ignore[type-arg]
    with urllib.request.urlopen(f"{ENGINE}/stats", timeout=5) as r:
        return json.load(r)  # type: ignore[no-any-return]


def _ends(settings: InfraSettings, topic: str) -> dict[int, int]:
    c = Consumer({"bootstrap.servers": settings.kafka_bootstrap_servers, "group.id": "probe"})
    ends = {
        p: c.get_watermark_offsets(TopicPartition(topic, p), timeout=10)[1]
        for p in range(settings.topic_partitions)
    }
    c.close()
    return ends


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


def _event(match_id: str, seq: int, kind: EventType, side: Side | None, clock: int,
           score: tuple[int, int], **extra: object) -> MatchEvent:  # fmt: skip
    return MatchEvent(
        event_id=f"{match_id}-{seq}", match_id=match_id, sequence=seq, type=kind,
        clock_seconds=clock, home_score=score[0], away_score=score[1], side=side,
        home_team_id="lagoa-funda", away_team_id="estrela-polar", **extra,  # type: ignore[arg-type]
    )  # fmt: skip


def _start_match(publisher: KafkaEventPublisher, match_id: str) -> None:
    for e in (
        _event(
            match_id, 1, EventType.LINEUP_ANNOUNCED, Side.HOME, 0, (0, 0), lineup_player_ids=HOME
        ),
        _event(
            match_id, 2, EventType.LINEUP_ANNOUNCED, Side.AWAY, 0, (0, 0), lineup_player_ids=AWAY
        ),
        _event(match_id, 3, EventType.KICK_OFF, None, 0, (0, 0)),
    ):
        publisher.publish(e, time.time_ns())
    publisher.flush(10)


def _trader(settings: InfraSettings, match_id: str, state: int) -> None:
    stamp = Timestamp()
    stamp.GetCurrentTime()
    command = market_status_pb2.MarketStatus(
        match_id=match_id, state=state, reason=market_status_pb2.MARKET_STATUS_REASON_MANUAL,
        changed_at=stamp, origin="trading-console",
    )  # fmt: skip
    p = Producer({"bootstrap.servers": settings.kafka_bootstrap_servers, "linger.ms": 0})
    p.produce(CONTROL, key=match_id.encode(), value=command.SerializeToString())
    p.flush(10)


def _home_odds(update: price_update_pb2.PriceUpdate) -> float:
    return next(
        p.odds for p in update.prices
        if p.market.market_type == common_pb2.MARKET_TYPE_MATCH_RESULT and p.selection_id == "HOME"
    )  # fmt: skip


def test_goal_suspends_reprices_and_reopens(settings: InfraSettings, compose: list[str]) -> None:
    run_compose(compose, "--profile", "engine", "up", "-d", "--wait", "pricing-engine", timeout=900)
    _engine_ready()
    match_id = str(uuid.uuid4())
    prices0, control0 = _ends(settings, PRICES), _ends(settings, CONTROL)
    publisher = KafkaEventPublisher(settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0})
    _start_match(publisher, match_id)
    publisher.publish(_event(match_id, 4, EventType.GOAL, Side.HOME, 600, (1, 0),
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
    assert [u.sequence for u in updates] == [1, 2] and updates[1].is_snapshot
    suspended_at = ours[0].changed_at.ToNanoseconds()
    repriced_at = updates[1].published_at.ToNanoseconds()
    reopened_at = ours[1].changed_at.ToNanoseconds()
    assert suspended_at <= repriced_at <= reopened_at, "suspend → reprice → reopen order"
    assert _home_odds(updates[1]) < _home_odds(updates[0])


def test_engine_recovers_its_state_after_being_killed(
    settings: InfraSettings, compose: list[str]
) -> None:
    run_compose(compose, "--profile", "engine", "up", "-d", "--wait", "pricing-engine", timeout=900)
    _engine_ready()
    match_id = str(uuid.uuid4())
    prices0 = _ends(settings, PRICES)
    publisher = KafkaEventPublisher(settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0})
    _start_match(publisher, match_id)
    publisher.publish(_event(match_id, 4, EventType.GOAL, Side.HOME, 600, (1, 0)), time.time_ns())
    publisher.flush(10)
    checkpoints0 = _ends(settings, CHECKPOINTS)
    _trader(settings, match_id, common_pb2.MARKET_STATE_SUSPENDED)
    _wait_for_checkpointed_trader_hold(settings, checkpoints0, match_id)
    before = _read(settings, PRICES, prices0, match_id, price_update_pb2.PriceUpdate, 1)
    last_sequence = before[-1].sequence

    run_compose(compose, "--profile", "engine", "kill", "pricing-engine")  # SIGKILL: no shutdown
    publisher.publish(_event(match_id, 5, EventType.GOAL, Side.HOME, 1_800, (2, 0)), time.time_ns())
    publisher.flush(10)
    mid = _ends(settings, PRICES)
    run_compose(compose, "--profile", "engine", "up", "-d", "--wait", "pricing-engine", timeout=300)
    _engine_ready()
    assert _stats()["engine"]["restored_matches"] >= 1

    held = _read(settings, PRICES, mid, match_id, price_update_pb2.PriceUpdate, 2)
    assert held == [], "the trader's suspension must survive the restart"
    _trader(settings, match_id, common_pb2.MARKET_STATE_OPEN)
    reopened = _read(settings, PRICES, mid, match_id, price_update_pb2.PriceUpdate, 3)
    assert len(reopened) == 1
    snapshot = reopened[0]
    assert snapshot.is_snapshot and snapshot.sequence == last_sequence + 1
    # The goal published while the engine was down was replayed: 2-0 makes home far likelier.
    assert _home_odds(snapshot) < _home_odds(before[-1])
