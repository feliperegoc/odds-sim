"""Distribution API book through Redpanda and Valkey (ADR 0011): the API's book of a live match
equals the engine's (`odds:book:` in Valkey), also when the API starts in the middle of the
match. Profiles `engine` and `api`; needs a trained model."""

import json
import time
import urllib.error
import urllib.request
import uuid

import redis

from feed_simulator.adapters.kafka import KafkaEventPublisher
from feed_simulator.domain.events import EventType, Side
from infra_tools import InfraSettings
from oddsim.v1 import common_pb2
from tests.infra.conftest import run_compose
from tests.infra.matches import EVENTS, engine_ready, match_event, start_match, trader_command

API = "http://localhost:9200"


def _get(path: str) -> tuple[int, dict]:  # type: ignore[type-arg]
    try:
        with urllib.request.urlopen(f"{API}{path}", timeout=3) as response:
            return response.status, json.load(response)
    except urllib.error.HTTPError as error:
        return error.code, {}


def _api_ready(timeout: float = 90) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            status, body = _get("/health")
            if status == 200 and body.get("ready"):
                return
        except OSError:
            pass
        time.sleep(0.5)
    raise AssertionError("distribution API not ready")


def _valkey_book(settings: InfraSettings, match_id: str) -> dict[str, str]:
    raw = redis.Redis(host=settings.infra_host, port=settings.valkey_port).hgetall(
        f"odds:book:{match_id}"
    )
    return {k.decode(): v.decode() for k, v in raw.items()}


def _api_book(match_id: str) -> dict[str, str] | None:
    status, body = _get(f"/internal/books/{match_id}")
    return body.get("fields") if status == 200 else None


def _converged(settings: InfraSettings, match_id: str, timeout: float = 15) -> dict[str, str]:
    """Waits until the API's book of the match equals Valkey's, field by field."""
    deadline = time.monotonic() + timeout
    api: dict[str, str] | None = None
    valkey: dict[str, str] = {}
    while time.monotonic() < deadline:
        valkey, api = _valkey_book(settings, match_id), _api_book(match_id)
        if api is not None and valkey and api == valkey:
            return api
        time.sleep(0.3)
    raise AssertionError(f"API book never matched Valkey's.\nAPI: {api}\nValkey: {valkey}")


def _up(compose: list[str]) -> None:
    run_compose(compose, "--profile", "engine", "--profile", "api", "up", "-d", "--wait",
                "pricing-engine", "distribution-api", timeout=900)  # fmt: skip
    engine_ready()
    _api_ready()


def test_api_book_follows_the_engine(settings: InfraSettings, compose: list[str]) -> None:
    _up(compose)
    match_id = str(uuid.uuid4())
    publisher = KafkaEventPublisher(settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0})
    start_match(publisher, match_id)
    first = _converged(settings, match_id)
    # The engine sends no command at kick-off: no state is stored until the first one (the
    # API shows such a match as OPEN to clients, step 6.3).
    assert first["_valid"] == "1" and first["_state"] == "MARKET_STATE_UNSPECIFIED"
    assert len([k for k in first if not k.startswith("_")]) > 20

    goal = match_event(match_id, 4, EventType.GOAL, Side.HOME, 600, (1, 0))
    publisher.publish(goal, time.time_ns())
    publisher.flush(10)
    after_goal = _converged(settings, match_id)
    assert int(after_goal["_sequence"]) > int(first["_sequence"])
    assert after_goal["MATCH_RESULT|0||HOME"] != first["MATCH_RESULT|0||HOME"]

    trader_command(settings, match_id, common_pb2.MARKET_STATE_SUSPENDED)
    assert _converged(settings, match_id)["_state"] == "MARKET_STATE_SUSPENDED"


def test_api_started_mid_match_catches_up(settings: InfraSettings, compose: list[str]) -> None:
    _up(compose)
    match_id = str(uuid.uuid4())
    publisher = KafkaEventPublisher(settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0})
    start_match(publisher, match_id)
    goal = match_event(match_id, 4, EventType.GOAL, Side.HOME, 600, (1, 0))
    publisher.publish(goal, time.time_ns())
    publisher.flush(10)
    _converged(settings, match_id)

    # The API dies and comes back mid-match: it must load Valkey and the recent messages.
    run_compose(compose, "--profile", "api", "kill", "distribution-api")
    second = match_event(match_id, 5, EventType.GOAL, Side.AWAY, 1_500, (1, 1))
    publisher.publish(second, time.time_ns())
    publisher.flush(10)
    run_compose(compose, "--profile", "api", "up", "-d", "--wait", "distribution-api", timeout=300)
    _api_ready()
    restarted = _converged(settings, match_id)
    assert restarted["_valid"] == "1"

    # And keeps following the match after the start-up.
    third = match_event(match_id, 6, EventType.GOAL, Side.HOME, 2_400, (2, 1))
    publisher.publish(third, time.time_ns())
    publisher.flush(10)
    later = _converged(settings, match_id)
    assert int(later["_sequence"]) > int(restarted["_sequence"])


def test_unknown_match_is_not_found(compose: list[str]) -> None:
    _up(compose)
    status, _ = _get(f"/internal/books/{uuid.uuid4()}")
    assert status == 404
