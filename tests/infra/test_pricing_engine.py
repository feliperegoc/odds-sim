"""Pricing engine through Redpanda (profile `engine`; needs a trained model: `make train`)."""

import asyncio
import json
import time
import urllib.request
import uuid
from collections import defaultdict

import clickhouse_connect
import pytest
import redis
from confluent_kafka import Consumer, Producer, TopicPartition
from google.protobuf.timestamp_pb2 import Timestamp

from feed_simulator.adapters.clock import SystemClock
from feed_simulator.adapters.kafka import KafkaEventPublisher
from feed_simulator.app.config import DEFAULT_LEAGUE_PATH, load_league
from feed_simulator.app.runner import plan_fixtures, run_matches
from feed_simulator.domain.events import EventType, MatchEvent, Side
from infra_tools import InfraSettings
from oddsim.v1 import common_pb2, market_status_pb2, price_update_pb2
from tests.infra.conftest import run_compose

PRICES = "prices.updates"
EVENTS = "match.events"
CONTROL = "markets.control"
ENGINE_URL = "http://localhost:9100"


def _get(path: str) -> dict:  # type: ignore[type-arg]
    with urllib.request.urlopen(f"{ENGINE_URL}{path}", timeout=5) as response:
        return json.load(response)  # type: ignore[no-any-return]


@pytest.fixture(scope="module", autouse=True)
def engine(compose: list[str]) -> None:
    # The image is normally built beforehand (`make engine-up`, as CI does); building the Rust
    # engine from scratch here can take several minutes, hence the generous timeout.
    run_compose(compose, "--profile", "engine", "up", "-d", "--wait", "pricing-engine", timeout=900)
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            if _get("/health").get("model_version"):
                return
        except OSError:
            pass
        time.sleep(0.5)
    pytest.fail("pricing engine has no model parameters: run `make history && make train`")


def _end_offsets(consumer: Consumer, settings: InfraSettings) -> dict[int, int]:
    return {
        p: consumer.get_watermark_offsets(TopicPartition(PRICES, p), timeout=10)[1]
        for p in range(settings.topic_partitions)
    }


def _consume_updates(
    settings: InfraSettings, start: dict[int, int], match_ids: set[str], wait_s: float
) -> dict[str, list[price_update_pb2.PriceUpdate]]:
    consumer = Consumer(
        {
            "bootstrap.servers": settings.kafka_bootstrap_servers,
            "group.id": f"engine-test-{uuid.uuid4()}",
            "enable.auto.commit": False,
        }
    )
    consumer.assign([TopicPartition(PRICES, p, o) for p, o in start.items()])
    updates: dict[str, list[price_update_pb2.PriceUpdate]] = defaultdict(list)
    deadline = time.monotonic() + wait_s
    while time.monotonic() < deadline:
        for msg in consumer.consume(num_messages=1000, timeout=0.5):
            assert msg.error() is None
            update = price_update_pb2.PriceUpdate.FromString(msg.value())
            if update.match_id in match_ids:
                assert msg.key() == update.match_id.encode()
                updates[update.match_id].append(update)
    consumer.close()
    return updates


def test_matches_through_redpanda_are_priced_in_numbered_deltas(settings: InfraSettings) -> None:
    probe = Consumer({"bootstrap.servers": settings.kafka_bootstrap_servers, "group.id": "probe"})
    start = _end_offsets(probe, settings)
    probe.close()

    league = load_league(DEFAULT_LEAGUE_PATH, minutes_override=20)
    fixtures = plan_fixtures(league, 4, seed=404, run_id=f"engine-test-{uuid.uuid4()}")
    publisher = KafkaEventPublisher(settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0})
    asyncio.run(run_matches(fixtures, league.rules, publisher, SystemClock(), speed=100))
    ids = {f.match_id for f in fixtures}
    updates = _consume_updates(settings, start, ids, wait_s=4)

    assert set(updates) == ids, "every match must be priced"
    for match_id, stream in updates.items():
        assert stream[0].is_snapshot and stream[0].sequence == 1
        assert [u.sequence for u in stream] == list(range(1, len(stream) + 1)), match_id
        for update in stream:
            assert update.source_event_id and update.published_at.seconds > 0
            for price in update.prices:
                assert price.withdrawn or price.odds >= 1.01
                assert 0 <= price.probability <= 1
    snapshot = next(iter(updates.values()))[0]
    kinds = {p.market.market_type for p in snapshot.prices}
    assert common_pb2.MARKET_TYPE_MATCH_RESULT in kinds
    assert common_pb2.MARKET_TYPE_PLAYER_TO_SCORE in kinds

    time.sleep(2)  # history is flushed to ClickHouse every second, off the critical path
    any_match = next(iter(ids))
    current = redis.Redis(host=settings.infra_host, port=settings.valkey_port).hgetall(
        f"odds:book:{any_match}"
    )
    assert int(current[b"_sequence"]) == len(updates[any_match])
    assert current[b"_valid"] == b"1"
    assert current[b"_state"].startswith(b"MARKET_STATE_")
    # The current book is every selection's latest fair probability and odds (ADR 0011).
    latest: dict[bytes, tuple[float, float]] = {}
    for update in updates[any_match]:
        for price in update.prices:
            m = price.market
            line = f"{m.line:g}" if m.line != int(m.line) else str(int(m.line))
            kind = common_pb2.MarketType.Name(m.market_type).removeprefix("MARKET_TYPE_")
            field = f"{kind}|{line}|{m.player_id}|{price.selection_id}".encode()
            latest[field] = (price.probability, price.odds)
    for field, (probability, odds) in latest.items():
        stored_probability, stored_odds, _ = current[field].split(b";")
        assert float(stored_probability) == probability, field
        assert float(stored_odds) == odds, field
    clickhouse = clickhouse_connect.get_client(
        host=settings.infra_host,
        port=settings.clickhouse_http_port,
        username=settings.clickhouse_user,
        password=settings.clickhouse_password.get_secret_value(),
    )
    rows = clickhouse.query(
        "SELECT count() FROM odds.odds_history WHERE match_id = {m:UUID}",
        parameters={"m": any_match},
    ).result_rows[0][0]
    assert rows == sum(len(u.prices) for u in updates[any_match])


class _Recording:
    """Forwards to Kafka and remembers when each event went out."""

    def __init__(self, inner: KafkaEventPublisher) -> None:
        self.inner = inner
        self.sent: list[tuple[MatchEvent, int]] = []

    def publish(self, event: MatchEvent, occurred_at_ns: int) -> None:
        self.sent.append((event, occurred_at_ns))
        self.inner.publish(event, occurred_at_ns)

    def flush(self, timeout_seconds: float):  # type: ignore[no-untyped-def]
        return self.inner.flush(timeout_seconds)


def test_engine_prices_during_the_pre_match_window(settings: InfraSettings) -> None:
    """Bets before the kick-off need prices before it (ADR 0012, occurrence 36)."""
    probe = Consumer({"bootstrap.servers": settings.kafka_bootstrap_servers, "group.id": "probe"})
    start = _end_offsets(probe, settings)
    probe.close()

    league = load_league(DEFAULT_LEAGUE_PATH, minutes_override=4)
    fixtures = plan_fixtures(league, 2, seed=36, run_id=f"pre-match-{uuid.uuid4()}")
    publisher = _Recording(
        KafkaEventPublisher(settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0})
    )
    asyncio.run(
        run_matches(
            fixtures, league.rules, publisher, SystemClock(), speed=100, pre_match_seconds=2
        )
    )
    ids = {f.match_id for f in fixtures}
    updates = _consume_updates(settings, start, ids, wait_s=4)

    assert set(updates) == ids
    for match_id in ids:
        lineups = [e for e, _ in publisher.sent
                   if e.match_id == match_id and e.type is EventType.LINEUP_ANNOUNCED]  # fmt: skip
        kick_off_ns = next(t for e, t in publisher.sent
                           if e.match_id == match_id and e.type is EventType.KICK_OFF)  # fmt: skip
        first = updates[match_id][0]
        assert first.is_snapshot and first.sequence == 1
        assert first.source_event_id == lineups[-1].event_id, "priced on the second lineup"
        published_ns = first.published_at.seconds * 1_000_000_000 + first.published_at.nanos
        assert published_ns < kick_off_ns, "the pre-match snapshot comes before the kick-off"


def _event(
    match_id: str,
    seq: int,
    kind: EventType,
    side: Side | None,
    clock: int,
    score: tuple[int, int],
    **extra: object,
) -> MatchEvent:
    return MatchEvent(
        event_id=f"{match_id}-{seq}",
        match_id=match_id,
        sequence=seq,
        type=kind,
        clock_seconds=clock,
        home_score=score[0],
        away_score=score[1],
        side=side,
        home_team_id="lagoa-funda",
        away_team_id="estrela-polar",
        **extra,  # type: ignore[arg-type]
    )


def _status(match_id: str, state: int, sequence: int) -> bytes:
    stamp = Timestamp()
    stamp.GetCurrentTime()
    return market_status_pb2.MarketStatus(
        match_id=match_id,
        state=state,
        sequence=sequence,
        changed_at=stamp,
        reason=market_status_pb2.MARKET_STATUS_REASON_GOAL,
    ).SerializeToString()


def test_nothing_is_published_while_a_match_is_suspended(settings: InfraSettings) -> None:
    match_id = str(uuid.uuid4())
    probe = Consumer({"bootstrap.servers": settings.kafka_bootstrap_servers, "group.id": "probe"})
    start = _end_offsets(probe, settings)
    probe.close()
    publisher = KafkaEventPublisher(settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0})
    control = Producer({"bootstrap.servers": settings.kafka_bootstrap_servers, "linger.ms": 0})

    home = tuple(f"lagoa-funda-{n:02d}" for n in (1, 2, 3, 4, 5, 6, 8, 10, 7, 9, 11))
    away = tuple(f"estrela-polar-{n:02d}" for n in (1, 2, 3, 4, 5, 6, 8, 10, 7, 9, 11))
    for event in (
        _event(
            match_id, 1, EventType.LINEUP_ANNOUNCED, Side.HOME, 0, (0, 0), lineup_player_ids=home
        ),
        _event(
            match_id, 2, EventType.LINEUP_ANNOUNCED, Side.AWAY, 0, (0, 0), lineup_player_ids=away
        ),
        _event(match_id, 3, EventType.KICK_OFF, None, 0, (0, 0)),
    ):
        publisher.publish(event, time.time_ns())
    publisher.flush(10)
    before = _consume_updates(settings, start, {match_id}, wait_s=2)[match_id]
    assert len(before) == 1 and before[0].is_snapshot

    mid = _end_offsets(
        Consumer({"bootstrap.servers": settings.kafka_bootstrap_servers, "group.id": "probe"}),
        settings,
    )
    control.produce(
        CONTROL,
        key=match_id.encode(),
        value=_status(match_id, common_pb2.MARKET_STATE_SUSPENDED, 1),
    )
    control.flush(10)
    time.sleep(0.5)
    for seq, clock, score in ((4, 600, (1, 0)), (5, 1200, (2, 0)), (6, 1800, (2, 1))):
        publisher.publish(
            _event(match_id, seq, EventType.GOAL, Side.HOME, clock, score), time.time_ns()
        )
    publisher.flush(10)
    during = _consume_updates(settings, mid, {match_id}, wait_s=2).get(match_id, [])
    # Only the engine's own SUSPENDED state update (no prices) may go out (ADR 0011, 3b).
    assert [u.sequence for u in during] == [2]
    assert during[0].state_change.state == common_pb2.MARKET_STATE_SUSPENDED
    held = [u for u in during if u.prices]
    assert held == [], "the engine published odds while the match was suspended"

    control.produce(
        CONTROL, key=match_id.encode(), value=_status(match_id, common_pb2.MARKET_STATE_OPEN, 2)
    )
    control.flush(10)
    reopened = _consume_updates(settings, mid, {match_id}, wait_s=2)[match_id]
    assert [u.sequence for u in reopened] == [2, 3, 4]
    assert reopened[1].is_snapshot, "the reopening snapshot comes before OPEN"
    assert reopened[2].state_change.state == common_pb2.MARKET_STATE_OPEN
