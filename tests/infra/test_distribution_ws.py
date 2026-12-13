"""Client WebSocket of the distribution API (ADR 0011, items 4, 6 and 7): snapshot on
subscribe, one gap-free sequence per match for odds and states, both frame formats,
reconnection without losing anything and snapshot requests. Profiles `engine` and `api`."""

import json
import time
import urllib.request
import uuid
from collections.abc import Callable
from typing import Any

import pytest
from google.protobuf.json_format import MessageToDict, ParseDict
from websockets.exceptions import ConnectionClosed, InvalidStatus
from websockets.sync.client import ClientConnection, connect

from feed_simulator.adapters.kafka import KafkaEventPublisher
from feed_simulator.domain.events import EventType, Side
from infra_tools import InfraSettings
from oddsim.v1 import distribution_pb2
from tests.infra.matches import EVENTS, match_event, start_match
from tests.infra.test_distribution_api import API, _converged, _up
from tests.infra.test_distribution_auth import Client, _call, _token, clients  # noqa: F401

WS = "ws://localhost:9200/ws"
JSON, BINARY = "oddsim.v1.json", "oddsim.v1.proto"


def _open(token: str, protocol: str = JSON) -> ClientConnection:
    return connect(WS, additional_headers={"Authorization": f"Bearer {token}"},
                   subprotocols=[protocol], open_timeout=5)  # type: ignore[list-item]  # fmt: skip


def _send(ws: ClientConnection, message: dict[str, Any]) -> None:
    if ws.subprotocol == BINARY:
        ws.send(ParseDict(message, distribution_pb2.ClientMessage()).SerializeToString())
    else:
        ws.send(json.dumps(message))


def _next(ws: ClientConnection, timeout: float = 10) -> dict[str, Any]:
    """Next message that is not a heartbeat, as canonical JSON (binary frames converted)."""
    deadline = time.monotonic() + timeout
    while True:
        raw = ws.recv(timeout=max(0.1, deadline - time.monotonic()))
        if isinstance(raw, bytes):
            assert ws.subprotocol == BINARY
            message = MessageToDict(distribution_pb2.ServerMessage.FromString(raw))
        else:
            assert ws.subprotocol != BINARY
            message = json.loads(raw)
        if "heartbeat" not in message:
            return message


def _body(message: dict[str, Any]) -> tuple[str, dict[str, Any]]:
    ((kind, body),) = message.items()
    return kind, body


Received = list[tuple[str, dict[str, Any]]]


def _collect(
    ws: ClientConnection, match_id: str, until: Callable[[str, dict[str, Any]], bool]
) -> Received:
    got = []
    while True:
        kind, body = _body(_next(ws))
        if body.get("matchId") != match_id:
            continue
        got.append((kind, body))
        if until(kind, body):
            return got


def _reopened(kind: str, body: dict[str, Any]) -> bool:
    return kind == "stateChange" and body["state"] == "MARKET_STATE_OPEN"


def _match(settings: InfraSettings) -> tuple[str, KafkaEventPublisher]:
    match_id = str(uuid.uuid4())
    publisher = KafkaEventPublisher(settings.kafka_bootstrap_servers, EVENTS, {"linger.ms": 0})
    start_match(publisher, match_id)
    _converged(settings, match_id)
    return match_id, publisher


def _goal(publisher: KafkaEventPublisher, match_id: str, seq: int, score: tuple[int, int]) -> None:
    publisher.publish(match_event(match_id, seq, EventType.GOAL, Side.HOME, 300 * seq, score),
                      time.time_ns())  # fmt: skip
    publisher.flush(10)


@pytest.mark.parametrize("protocol", [JSON, BINARY])
def test_a_goal_arrives_as_one_gap_free_sequence(
    settings: InfraSettings, compose: list[str], clients: list[Client], protocol: str  # noqa: F811
) -> None:
    _up(compose)
    match_id, publisher = _match(settings)
    with _open(_token(clients[0]), protocol) as ws:
        assert ws.subprotocol == protocol
        _send(ws, {"subscribe": {"matchIds": [match_id]}})
        kind, snapshot = _body(_next(ws))
        assert kind == "snapshot" and snapshot["state"] == "MARKET_STATE_OPEN"
        # Canonical JSON omits default values: a withdrawn selection has no odds field.
        assert all(s.get("withdrawn") or s["odds"] >= 1.01 for s in snapshot["selections"])
        markets = {s["market"]["marketType"] for s in snapshot["selections"]}
        assert markets == {"MARKET_TYPE_MATCH_RESULT", "MARKET_TYPE_TOTAL_GOALS"}  # its catalog

        _goal(publisher, match_id, 4, (1, 0))
        got = _collect(ws, match_id, _reopened)
        sequences = [int(body["sequence"]) for _, body in got]
        start = int(snapshot["sequence"])
        assert sequences == list(range(start + 1, start + 1 + len(got))), sequences
        suspended = next(
            i
            for i, (k, b) in enumerate(got)
            if k == "stateChange" and b["state"].endswith("SUSPENDED")
        )
        assert got[suspended][1]["reason"] == "MARKET_STATUS_REASON_GOAL"
        repriced = [i for i, (k, _) in enumerate(got) if k == "snapshot"]
        assert repriced and suspended < repriced[-1] < len(got) - 1, [k for k, _ in got]


def test_a_dropped_socket_recovers_without_losing_anything(
    settings: InfraSettings, compose: list[str], clients: list[Client]  # noqa: F811
) -> None:
    _up(compose)
    match_id, publisher = _match(settings)
    token = _token(clients[0])
    with _open(token) as ws:
        _send(ws, {"subscribe": {"matchIds": [match_id]}})
        _, before = _body(_next(ws))
    # While the client is away, a goal changes everything.
    _goal(publisher, match_id, 4, (1, 0))
    time.sleep(1.5)
    with _open(token) as ws:
        _send(ws, {"subscribe": {"matchIds": [match_id]}})
        kind, after = _body(_next(ws))
    assert kind == "snapshot" and int(after["sequence"]) > int(before["sequence"])
    status, rest = _call("GET", f"/markets?match_id={match_id}", token=token)
    assert status == 200
    odds = {
        (s["market"]["marketType"], s["selectionId"]): s.get("odds", 0.0)
        for s in after["selections"]
    }
    expected = {
        (s["market"]["marketType"], s["selectionId"]): s.get("odds", 0.0)
        for s in rest["selections"]
    }
    assert odds == expected, "the snapshot after reconnecting is the current book"
    assert odds != {(s["market"]["marketType"], s["selectionId"]): s.get("odds", 0.0)
                    for s in before["selections"]}  # fmt: skip


def test_a_client_that_sees_a_gap_gets_a_fresh_snapshot(
    settings: InfraSettings, compose: list[str], clients: list[Client]  # noqa: F811
) -> None:
    _up(compose)
    match_id, _ = _match(settings)
    with _open(_token(clients[0])) as ws:
        _send(ws, {"subscribe": {"matchIds": [match_id]}})
        _, first = _body(_next(ws))
        _send(ws, {"snapshotRequest": {"matchId": match_id}})
        kind, again = _body(_next(ws))
        assert kind == "snapshot" and again["sequence"] == first["sequence"]
        _send(ws, {"snapshotRequest": {"matchId": str(uuid.uuid4())}})
        kind, error = _body(_next(ws))
        assert kind == "error" and error["code"] == "ERROR_CODE_UNKNOWN_MATCH"


def test_no_token_no_socket(compose: list[str]) -> None:
    _up(compose)
    with pytest.raises(InvalidStatus) as refused:
        connect(WS, open_timeout=5)
    assert refused.value.response.status_code == 401


def _latency(format_name: str) -> dict[str, Any]:
    with urllib.request.urlopen(f"{API}/stats", timeout=3) as response:
        stats = json.load(response)["latency"]
    return {"clock_skew": stats["clock_skew"], **stats["event_to_frame_ms"][format_name]}


@pytest.mark.parametrize("protocol", [JSON, BINARY])
def test_streamed_frames_carry_the_event_time_and_the_api_measures_them(
    settings: InfraSettings, compose: list[str], clients: list[Client], protocol: str  # noqa: F811
) -> None:
    """ADR 0011, item 11. The goal is published from the host, whose clock may differ from the
    API's (ocorrência 15): only the presence of the samples is checked here, never values."""
    _up(compose)
    urllib.request.urlopen(urllib.request.Request(f"{API}/stats/reset", method="POST"), timeout=3)
    match_id, publisher = _match(settings)
    with _open(_token(clients[0]), protocol) as ws:
        _send(ws, {"subscribe": {"matchIds": [match_id]}})
        kind, snapshot = _body(_next(ws))
        assert kind == "snapshot" and "sourceEventCreatedAt" not in snapshot, "a subscription"
        _goal(publisher, match_id, 4, (1, 0))
        got = _collect(ws, match_id, _reopened)
    streamed = [(k, b) for k, b in got if k in ("stateChange", "snapshot")]
    assert streamed and all("sourceEventCreatedAt" in b for _, b in streamed), streamed
    format_name = "binary" if protocol == BINARY else "json"
    latency = _latency(format_name)
    measured = sum(latency.get(k, {}).get("count", 0) for k in ("state", "snapshot"))
    assert measured + latency["clock_skew"] >= len(streamed), latency


@pytest.mark.parametrize("url", [WS, "ws://localhost:8000/ws"], ids=["api", "gateway"])
def test_a_client_close_is_answered(
    compose: list[str], clients: list[Client], url: str  # noqa: F811
) -> None:
    """The server answers the client's close frame: a normal close is not an abnormal 1006."""
    _up(compose)
    token = _token(clients[0])
    # An unbounded queue: the client keeps reading while the snapshots still arrive (a full
    # queue would stop it reading and stall the server mid-send, which is the client's doing).
    with connect(url, additional_headers={"Authorization": f"Bearer {token}"}, open_timeout=5,
                 close_timeout=3, max_queue=None) as ws:  # fmt: skip
        _send(ws, {"subscribe": {}})
        ws.recv(timeout=5)
        ws.close()
        received = ws.protocol.close_rcvd
    assert received is not None, "the server dropped the socket without a close frame"
    assert received.code == 1000


def test_an_oversized_client_message_closes_only_that_socket(
    compose: list[str], clients: list[Client]  # noqa: F811
) -> None:
    """Client messages are capped (64 KiB): a larger one closes the socket with 1009."""
    _up(compose)
    token = _token(clients[0])
    with _open(token) as other, _open(token) as ws:
        ws.send(json.dumps({"subscribe": {"matchIds": ["x" * 36] * 2_000}}))  # ~80 KB
        with pytest.raises(ConnectionClosed):
            while True:
                ws.recv(timeout=5)
        assert ws.close_code == 1009
        _send(other, {"subscribe": {"matchIds": [str(uuid.uuid4())]}})
        kind, _ = _body(_next(other))
        assert kind == "error", "the other socket is untouched"
