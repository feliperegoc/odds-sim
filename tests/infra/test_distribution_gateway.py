"""Envoy in front of the distribution API (ADR 0011, item 10): only the public API goes
through, the token is checked before the API, WebSocket frames keep their order, and each
client (or each address, on public routes) has its own rate-limit bucket. Profiles `engine`
and `api`."""

import json
import time
import urllib.error
import urllib.request
import uuid
from collections.abc import Iterator

import pytest
from websockets.exceptions import InvalidStatus
from websockets.sync.client import ClientConnection, connect

from infra_tools import InfraSettings
from tests.infra.conftest import run_compose
from tests.infra.test_distribution_api import _api_ready, _up, _validate
from tests.infra.test_distribution_auth import Client, _token, clients  # noqa: F401
from tests.infra.test_distribution_ws import (
    JSON,
    _body,
    _collect,
    _goal,
    _match,
    _next,
    _reopened,
    _send,
)

GATEWAY = "http://localhost:8000"
GATEWAY_WS = "ws://localhost:8000/ws"
UNKNOWN_MARKET = f"/markets?match_id={uuid.uuid4()}"
Response = tuple[int, dict[str, str], bytes]


def _gw(path: str, *, token: str | None = None, headers: dict[str, str] | None = None) -> Response:
    request = urllib.request.Request(f"{GATEWAY}{path}", headers=headers or {})
    if token:
        request.add_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(request, timeout=5) as response:
            return response.status, dict(response.headers), response.read()
    except urllib.error.HTTPError as error:
        return error.code, dict(error.headers), error.read()


def _gw_open(token: str, protocol: str = JSON) -> ClientConnection:
    return connect(GATEWAY_WS, additional_headers={"Authorization": f"Bearer {token}"},
                   subprotocols=[protocol], open_timeout=5)  # type: ignore[list-item]  # fmt: skip


def _gateway_up(compose: list[str], env: dict[str, str] | None = None) -> None:
    """API, engine and gateway up; `env` recreates the gateway with other limits."""
    _up(compose)
    recreate = ("--force-recreate",) if env is not None else ()
    run_compose(compose, "--profile", "api", "up", "-d", "--wait", *recreate, "gateway",
                timeout=300, env=env)  # fmt: skip


def _accepts(token: str, client_id: str, timeout: float = 30) -> None:
    """Waits until the gateway knows the API's current key: the API signs with a new key on
    every start, and the gateway refreshes its JWKS copy every few seconds."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            if _gw(f"/clients/{client_id}/config", token=token)[0] == 200:
                return
        except OSError:
            pass
        time.sleep(0.5)
    raise AssertionError("the gateway never accepted a fresh token")


def test_only_the_public_api_goes_through(compose: list[str]) -> None:
    _gateway_up(compose)
    status, _, body = _gw("/fixtures")
    assert status == 200
    _validate(json.loads(body), "/fixtures")
    status, _, body = _gw("/.well-known/jwks.json")
    assert status == 200 and json.loads(body)["keys"][0]["crv"] == "Ed25519"
    for operations in ("/health", "/stats", "/internal/books/x", "/"):
        assert _gw(operations)[0] == 404, operations


def test_the_gateway_checks_the_token_first(
    compose: list[str], clients: list[Client]  # noqa: F811
) -> None:
    _gateway_up(compose)
    low, high = clients
    token = _token(low)
    _accepts(token, low.id)
    status, _, body = _gw(f"/clients/{low.id}/config", token=token)
    _validate(json.loads(body), "/clients/{client_id}/config")
    assert _gw(f"/clients/{high.id}/config", token=token)[0] == 403
    assert _gw(UNKNOWN_MARKET, token=token)[0] == 404, "reaches the API, which knows no such match"
    for bad in (None, token[:-4] + "AAAA", "not-a-jwt"):
        status, headers, _ = _gw(UNKNOWN_MARKET, token=bad)
        assert status == 401, bad
        assert headers.get("www-authenticate", "").startswith("Bearer"), headers
    with pytest.raises(InvalidStatus) as refused:
        connect(GATEWAY_WS, open_timeout=5)
    assert refused.value.response.status_code == 401


def test_a_goal_crosses_the_gateway_in_order(
    settings: InfraSettings, compose: list[str], clients: list[Client]  # noqa: F811
) -> None:
    _gateway_up(compose)
    token = _token(clients[0])
    _accepts(token, clients[0].id)
    match_id, publisher = _match(settings)
    with _gw_open(token) as ws:
        assert ws.subprotocol == JSON
        _send(ws, {"subscribe": {"matchIds": [match_id]}})
        kind, snapshot = _body(_next(ws))
        assert kind == "snapshot"
        _goal(publisher, match_id, 4, (1, 0))
        got = _collect(ws, match_id, _reopened)
    start = int(snapshot["sequence"])
    sequences = [int(body["sequence"]) for _, body in got]
    assert sequences == list(range(start + 1, start + 1 + len(got))), sequences


def test_a_new_api_key_is_accepted_after_a_restart(
    compose: list[str], clients: list[Client]  # noqa: F811
) -> None:
    """Without API_JWT_PRIVATE_KEY the API signs with a new key on every start; the gateway
    picks it up within GATEWAY_JWKS_CACHE (10 s by default)."""
    _gateway_up(compose)
    before = _token(clients[0])
    _accepts(before, clients[0].id)
    run_compose(compose, "--profile", "api", "restart", "distribution-api", timeout=120)
    _api_ready()
    after = _token(clients[0])
    started = time.monotonic()
    _accepts(after, clients[0].id, timeout=20)
    assert time.monotonic() - started < 15
    assert _gw(f"/clients/{clients[0].id}/config", token=before)[0] == 401, "old key is gone"


TIGHT = {
    "GATEWAY_CLIENT_BURST": "3",
    "GATEWAY_CLIENT_REFILL": "1",
    "GATEWAY_PUBLIC_BURST": "3",
    "GATEWAY_PUBLIC_REFILL": "1",
    "GATEWAY_REFILL_INTERVAL": "60s",
}


@pytest.fixture
def tight_gateway(compose: list[str]) -> Iterator[None]:
    """The gateway with buckets of 3 requests and one more per minute; defaults restored after."""
    _gateway_up(compose, env=TIGHT)
    yield
    _gateway_up(compose, env={})


def _limited(response: Response) -> bool:
    status, headers, _ = response
    if status != 429:
        return False
    lowered = {k.lower(): v for k, v in headers.items()}
    assert lowered.get("x-ratelimit-limit") == TIGHT["GATEWAY_CLIENT_BURST"], headers
    return True


def test_each_client_has_its_own_bucket(
    compose: list[str], clients: list[Client], tight_gateway: None  # noqa: F811
) -> None:
    low, high = clients
    low_token, high_token = _token(low), _token(high)
    _accepts(low_token, low.id)  # first of low's 3 requests
    assert [_gw(f"/clients/{low.id}/config", token=low_token)[0] for _ in range(2)] == [200, 200]
    assert _limited(_gw(f"/clients/{low.id}/config", token=low_token))
    assert _limited(_gw(UNKNOWN_MARKET, token=low_token)), "one bucket for every route of a client"
    with pytest.raises(InvalidStatus) as refused:
        _gw_open(low_token)
    assert refused.value.response.status_code == 429, "opening a socket counts too"

    # Another client still has its whole bucket, and naming the first client changes nothing.
    spoofed = {"x-client-id": low.id}
    own = f"/clients/{high.id}/config"
    statuses = [_gw(own, token=high_token, headers=spoofed)[0] for _ in range(3)]
    assert statuses == [200, 200, 200]
    assert _limited(_gw(UNKNOWN_MARKET, token=high_token))


def test_public_routes_have_a_bucket_per_address(compose: list[str], tight_gateway: None) -> None:
    assert [_gw("/fixtures")[0] for _ in range(3)] == [200, 200, 200]
    assert _limited(_gw("/fixtures"))
    assert _limited(_gw("/.well-known/jwks.json"))
