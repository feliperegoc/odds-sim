"""Every topic accepts and returns a Protobuf message, keyed by match_id."""

import time
import uuid
from collections.abc import Callable

import pytest
from confluent_kafka import Consumer, KafkaException, Producer, TopicPartition
from confluent_kafka.admin import AdminClient
from google.protobuf.message import Message
from google.protobuf.timestamp_pb2 import Timestamp

from infra_tools import InfraSettings
from infra_tools.settings import KAFKA_TOPICS
from oddsim.v1 import (
    bet_pb2,
    common_pb2,
    engine_checkpoint_pb2,
    market_status_pb2,
    match_event_pb2,
    model_parameters_pb2,
    price_update_pb2,
    settlement_pb2,
    simulator_heartbeat_pb2,
)

CREATED_AT_HEADER = "x-created-at-ns"


def _now() -> Timestamp:
    ts = Timestamp()
    ts.GetCurrentTime()
    return ts


def _market(match_id: str) -> common_pb2.MarketKey:
    return common_pb2.MarketKey(
        match_id=match_id, market_type=common_pb2.MARKET_TYPE_TOTAL_GOALS, line=2.5
    )


def _match_event(match_id: str) -> Message:
    return match_event_pb2.MatchEvent(
        event_id=str(uuid.uuid4()),
        match_id=match_id,
        sequence=1,
        type=match_event_pb2.MATCH_EVENT_TYPE_GOAL,
        team=common_pb2.TEAM_HOME,
        player_id="player-9",
        match_clock_seconds=1234,
        home_score=1,
        occurred_at=_now(),
    )


def _price_update(match_id: str) -> Message:
    return price_update_pb2.PriceUpdate(
        match_id=match_id,
        sequence=42,
        is_snapshot=False,
        prices=[
            price_update_pb2.SelectionPrice(
                market=_market(match_id),
                selection_id="OVER",
                probability=0.55,
                odds=1.72,
                state=common_pb2.MARKET_STATE_OPEN,
            )
        ],
        published_at=_now(),
    )


def _market_status(match_id: str) -> Message:
    return market_status_pb2.MarketStatus(
        match_id=match_id,
        state=common_pb2.MARKET_STATE_SUSPENDED,
        reason=market_status_pb2.MARKET_STATUS_REASON_GOAL,
        sequence=7,
        changed_at=_now(),
    )


def _bet(match_id: str) -> Message:
    return bet_pb2.Bet(
        bet_id=str(uuid.uuid4()),
        client_id=str(uuid.uuid4()),
        bettor_id=str(uuid.uuid4()),
        market=_market(match_id),
        selection_id="OVER",
        requested_odds=1.72,
        stake_minor=1_000,
        currency="EUR",
        is_live=True,
        placed_at=_now(),
    )


def _bet_decision(match_id: str) -> Message:
    return bet_pb2.BetDecision(
        bet_id=str(uuid.uuid4()),
        match_id=match_id,
        status=bet_pb2.BET_DECISION_STATUS_REJECTED,
        reason=bet_pb2.BET_REJECTION_REASON_MARKET_SUSPENDED,
        decided_at=_now(),
        client_id=str(uuid.uuid4()),
    )


def _settlement(match_id: str) -> Message:
    return settlement_pb2.Settlement(
        bet_id=str(uuid.uuid4()),
        match_id=match_id,
        market=common_pb2.MarketKey(
            match_id=match_id, market_type=common_pb2.MARKET_TYPE_MATCH_RESULT
        ),
        outcome=settlement_pb2.SETTLEMENT_OUTCOME_WON,
        payout_minor=2100,
        settled_at=_now(),
    )


def _model_parameters(match_id: str) -> Message:
    return model_parameters_pb2.ModelParameters(
        model_name=f"test-{match_id}",
        version="1",
        algorithm="dixon-coles",
        rho=-0.05,
        pairs=[
            model_parameters_pb2.PairRates(
                home_team_id="a", away_team_id="b", home_rate=1.6, away_rate=1.1
            )
        ],
        trained_at=_now(),
    )


def _heartbeat(match_id: str) -> Message:
    return simulator_heartbeat_pb2.SimulatorHeartbeat(run_id=match_id, sent_at=_now())


def _checkpoint(match_id: str) -> Message:
    return engine_checkpoint_pb2.EngineCheckpoint(
        partition=0,
        next_offset=42,
        matches=[
            engine_checkpoint_pb2.MatchSnapshot(match_id=match_id, home_goals=1, started=True)
        ],
        taken_at=_now(),
    )


MESSAGES: dict[str, Callable[[str], Message]] = {
    "match.events": _match_event,
    "prices.updates": _price_update,
    "markets.control": _market_status,
    "bets.placed": _bet,
    "bets.decisions": _bet_decision,
    "bets.settlements": _settlement,
    "models.parameters": _model_parameters,
    "simulator.heartbeat": _heartbeat,
    "engine.checkpoints": _checkpoint,
}


@pytest.fixture(scope="module")
def producer(settings: InfraSettings) -> Producer:
    return Producer(
        {
            "bootstrap.servers": settings.kafka_bootstrap_servers,
            "enable.idempotence": True,
            "acks": "all",
        }
    )


def _produce(producer: Producer, topic: str, key: str, value: bytes) -> tuple[int, int]:
    """Produces one message synchronously and returns (partition, offset)."""
    delivered: dict[str, tuple[int, int]] = {}

    def on_delivery(err: object, msg: object) -> None:
        if err is not None:
            raise KafkaException(err)
        delivered["at"] = (msg.partition(), msg.offset())  # type: ignore[attr-defined]

    producer.produce(
        topic,
        key=key.encode(),
        value=value,
        headers={CREATED_AT_HEADER: str(time.time_ns()).encode()},
        on_delivery=on_delivery,
    )
    assert producer.flush(10) == 0, "message not delivered within 10 s"
    return delivered["at"]


def test_message_table_covers_every_topic() -> None:
    assert set(MESSAGES) == set(KAFKA_TOPICS)


def test_topics_exist_with_configured_partitions(settings: InfraSettings) -> None:
    admin = AdminClient({"bootstrap.servers": settings.kafka_bootstrap_servers})
    metadata = admin.list_topics(timeout=10)
    for topic in KAFKA_TOPICS:
        assert topic in metadata.topics, f"missing topic {topic}"
        assert len(metadata.topics[topic].partitions) == settings.topic_partitions


@pytest.mark.parametrize("topic", sorted(MESSAGES))
def test_protobuf_roundtrip(settings: InfraSettings, producer: Producer, topic: str) -> None:
    match_id = str(uuid.uuid4())
    sent = MESSAGES[topic](match_id)
    partition, offset = _produce(producer, topic, match_id, sent.SerializeToString())

    consumer = Consumer(
        {
            "bootstrap.servers": settings.kafka_bootstrap_servers,
            "group.id": f"test-{uuid.uuid4()}",
            "enable.auto.commit": False,
        }
    )
    try:
        consumer.assign([TopicPartition(topic, partition, offset)])
        msg = consumer.poll(10)
    finally:
        consumer.close()

    assert msg is not None, "message not consumed within 10 s"
    assert msg.error() is None
    assert msg.key() == match_id.encode()
    received = type(sent).FromString(msg.value())
    assert received == sent
    headers = dict(msg.headers() or [])
    assert int(headers[CREATED_AT_HEADER]) <= time.time_ns()


def test_same_match_id_always_lands_on_same_partition(producer: Producer) -> None:
    match_id = str(uuid.uuid4())
    payload = _match_event(match_id).SerializeToString()
    partitions = {_produce(producer, "match.events", match_id, payload)[0] for _ in range(5)}
    assert len(partitions) == 1
